//! Bento's repository as it is at the release that a project takes, or at
//! another commit: where Cargo keeps it, and what this command reads there.
//!
//! Nothing of it is compiled into the command. A project is made of the files
//! of the release that its packages come from, whichever command makes it, so
//! that a later one can make the same project again, to see what a newer
//! release changes in it.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
};

use checks::upgrade::{self, GUIDE, Guide, Version};
use serde_json::Value;

use crate::{
    addresses::Addresses,
    manifest::Manifest,
    package::LICENCE,
    recipe::{FORMAT, Recipe, Unusable, holds},
    record::FRAMEWORK,
    source::{REPOSITORY, Source},
};

/// This command's package, and its folder in the repository.
pub(crate) const COMMAND: &str = env!("CARGO_PKG_NAME");

/// The end of the name of each file that is written by hand for projects, but
/// the recipe: nothing takes one for a file of the repository's own.
const TEMPLATE: &str = ".tmpl";

/// The package that a manifest names to have Cargo fetch the repository: of
/// Bento's, the one that brings the fewest others.
const SMALLEST: &str = "bento-kernel";

/// Where a package of crates.io, whose files are those of one folder alone,
/// holds the files of the repository that a project is made of, which
/// [`crate::pack`] puts there. The list of all that the repository has is
/// beside it, in `repository.txt`, a path a line.
pub(crate) const PACKED: &str = "repository";

/// What follows the name of each `Cargo.toml` in there: Cargo leaves out of a
/// package every folder that has a manifest, as another package's.
const PACKED_MANIFEST: &str = ".packed";

/// The first release that a project can take. Those before it have neither the
/// recipe nor packages by the names that a project gives them.
const FIRST: &str = "v0.5.0";

#[derive(Debug)]
pub struct Release {
    root: PathBuf,
    pub source: Source,
    /// Which commit it is, where Cargo has it from git.
    commit: Option<String>,
    /// Bento's version there.
    pub version: String,
    /// Every file of the repository, by its path from the root.
    pub files: BTreeSet<String>,
    pub manifest: Manifest,
    pub recipe: Recipe,
    /// The files written by hand for projects, by the path that each gets.
    pub written: BTreeMap<String, String>,
}

impl Release {
    /// Finds the release that `source` names, fetching it where it is not on
    /// this machine. Cargo runs in `near`, and so with the settings that it
    /// has there, such as a mirror of crates.io.
    pub fn find(source: Source, near: &Path) -> Result<Self, String> {
        let (root, source, commit) = match source {
            Source::Path(root) => (root.clone(), Source::Path(root), None),
            source => fetch(source, near)?,
        };
        Ok(Self {
            commit,
            ..Self::at(root, source)?
        })
    }

    /// The release that `source` names, whose files are in `root`.
    pub fn at(root: PathBuf, source: Source) -> Result<Self, String> {
        let packed = source.packed();
        let read = |path: &str| read(&root, path, packed);
        let manifest = Manifest::parse(&read("Cargo.toml")?)
            .map_err(|err| format!("could not read Bento's Cargo.toml: {err}"))?;
        let version = manifest
            .package_value("version")
            .ok_or("Bento's Cargo.toml has no version")?
            .to_owned();
        let from = source.describe();

        let template = format!("{COMMAND}/template/");
        let recipe_path = format!("{template}recipe.toml");
        if !root.join(&recipe_path).is_file() {
            return Err(format!(
                "{from} has no {recipe_path}, which says what a project starts with: it is from \
                 before this command. {}",
                instead()
            ));
        }
        let recipe = Recipe::parse(&read(&recipe_path)?).map_err(|unusable| match unusable {
            Unusable::Format(format) => format!(
                "{from} describes its projects in format {format}, and this command, {}, reads \
                 format {FORMAT}. Install the command of that release, then try again:\n  {}",
                env!("CARGO_PKG_VERSION"),
                source.install(&version)
            ),
            Unusable::Wrong(why) => format!("{recipe_path} of {from} is not right: {why}"),
        })?;

        let files = files(&root, packed)?;
        let written = files
            .range(template.clone()..)
            .take_while(|path| path.starts_with(&template))
            .filter(|path| **path != recipe_path)
            .map(|path| {
                let theirs = &path[template.len()..];
                let theirs = theirs.strip_suffix(TEMPLATE).unwrap_or(theirs);
                Ok((theirs.to_owned(), read(path)?))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            root,
            source,
            commit: None,
            version,
            files,
            manifest,
            recipe,
            written,
        })
    }

    /// The text of the repository's file at `path`.
    pub fn read(&self, path: &str) -> Result<String, String> {
        read(&self.root, path, self.source.packed())
    }

    /// The files that a command reads of a release, which its package has to
    /// hold on crates.io. Name here what one comes to read besides.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &String> {
        let Recipe { taken, read, .. } = &self.recipe;
        let listed: Vec<String> = taken
            .iter()
            .chain(read)
            .cloned()
            .chain(["template", "codemods"].map(|folder| format!("{COMMAND}/{folder}")))
            .chain(self.guides_path())
            .chain([LICENCE.to_owned()])
            .collect();
        self.files.iter().filter(move |path| holds(&listed, path))
    }

    /// Its version, as a release has one.
    pub fn number(&self) -> Result<Version, String> {
        Version::parse(&self.version).ok_or_else(|| {
            format!(
                "{} is of version {}, which is no release's, such as 0.5.0",
                self.source.describe(),
                self.version
            )
        })
    }

    /// Whether it was made after `commit`, from it. `None` where git cannot
    /// tell.
    pub fn has(&self, commit: &str) -> Option<bool> {
        upgrade::has(&self.root, self.commit.as_deref()?, commit)
    }

    /// The guide that says what each release up to this one asks of a
    /// project.
    pub fn guide(&self) -> Result<Guide, String> {
        let path = self.guides_path()?;
        let from = self.source.describe();
        if !self.files.contains(&path) {
            return Err(format!(
                "{from} has no {path}, which says what a release asks of a project: it is from \
                 before `cargo bento update`"
            ));
        }
        Guide::parse(&self.read(&path)?).map_err(|why| {
            format!(
                "this command, {}, cannot read {path} of {from}: {why}. The command of that \
                 release may, so install that one, then try again:\n  {}",
                env!("CARGO_PKG_VERSION"),
                self.source.install(&self.version)
            )
        })
    }

    /// Where the guide is: the package `framework` holds it.
    fn guides_path(&self) -> Result<String, String> {
        let packages = self.manifest.packages();
        let folder = packages
            .get(FRAMEWORK)
            .ok_or_else(|| format!("{} has no package {FRAMEWORK}", self.source.describe()))?;
        Ok(format!("{}/{GUIDE}", folder.display()))
    }

    /// `text`, a part of the guide, whose links lead to GitHub, for a reader
    /// who has only the text.
    pub fn for_a_terminal(&self, text: &str) -> String {
        let addresses = Addresses {
            project: &BTreeSet::new(),
            repository: &self.files,
            url: REPOSITORY,
            reference: &self.source.reference(&self.version),
        };
        // A link that leads nowhere is no reason to keep the text from them.
        self.guides_path()
            .and_then(|path| addresses.in_links(&path, text))
            .unwrap_or_else(|_| text.to_owned())
    }

    /// The rules that make edits which `section` of the guide asks for, such
    /// as `0.6.0`: files that the program `ast-grep` reads, in the order of
    /// their names.
    pub fn codemods(&self, section: &str) -> Vec<PathBuf> {
        let folder = format!("{COMMAND}/codemods/{section}/");
        self.files
            .range(folder.clone()..)
            .take_while(|path| path.starts_with(&folder))
            .filter(|path| path.ends_with(".yml"))
            .map(|path| self.root.join(path))
            .collect()
    }
}

/// Every file of the repository in `root`: those that git tracks, or would, or
/// the ones that a package of crates.io lists.
fn files(root: &Path, packed: bool) -> Result<BTreeSet<String>, String> {
    if packed {
        let listed = root.with_extension("txt");
        let listed = fs::read_to_string(&listed)
            .map_err(|err| format!("could not read {}: {err}", listed.display()))?;
        return Ok(listed.lines().map(str::to_owned).collect());
    }
    let mut unreadable = Vec::new();
    let files = checks::links::files(root, &mut unreadable);
    match unreadable.into_iter().next() {
        Some(problem) => Err(problem),
        None => Ok(files),
    }
}

/// Has Cargo fetch the repository that `source` names, and says where it is,
/// and at which commit, where it is from git. A commit gets its one name that
/// lasts, the whole of its hash, whatever it was asked for by.
fn fetch(source: Source, near: &Path) -> Result<(PathBuf, Source, Option<String>), String> {
    let package = if source.packed() { COMMAND } else { SMALLEST };
    let (folder, commit) = fetched(package, &source, near)?;
    let root = if source.packed() {
        folder.join(PACKED)
    } else {
        folder
            .ancestors()
            .find(|folder| folder.join("Cargo.lock").is_file())
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("found no Cargo.lock in or above {}", folder.display()))?
    };
    let source = match (source, &commit) {
        (Source::Rev(_), Some(commit)) => Source::Rev(commit.clone()),
        (source, _) => source,
    };
    Ok((root, source, commit))
}

/// Has Cargo, run in `near`, fetch `package`, one of Bento's, from `source`,
/// and says in which folder it keeps it.
pub fn folder_of(package: &str, source: &Source, near: &Path) -> Result<PathBuf, String> {
    fetched(package, source, near).map(|(folder, _)| folder)
}

/// Has Cargo, run in `near`, fetch `package` from `source`, and says in which
/// folder it keeps it, and of which commit it is, where it is from git.
///
/// Cargo fetches what a package depends on, so one is made for that, and then
/// asked for where the dependency is.
fn fetched(
    package: &str,
    source: &Source,
    near: &Path,
) -> Result<(PathBuf, Option<String>), String> {
    let failed = |err: std::io::Error| format!("could not make a temporary folder: {err}");

    let scratch = tempfile::tempdir().map_err(failed)?;
    let manifest = scratch.path().join("Cargo.toml");
    let text = format!(
        "[package]\nname = \"scratch\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
         [workspace]\n\n[dependencies]\nfound = {}\n",
        source.exactly(package)
    );
    fs::write(&manifest, text).map_err(failed)?;
    fs::create_dir(scratch.path().join("src")).map_err(failed)?;
    fs::write(scratch.path().join("src/lib.rs"), "").map_err(failed)?;

    let output = checks::cargo(near)
        .args(["metadata", "--format-version", "1", "--manifest-path"])
        .arg(&manifest)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| format!("could not run cargo: {err}"))?;
    let what = source.describe();
    if !output.status.success() {
        return Err(format!(
            "cargo could not fetch {what}, and says why above. {}",
            instead()
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("could not read what cargo says of {what}: {err}"))?;
    metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|found| found["name"] == package)
        .and_then(|found| {
            let folder = Path::new(found["manifest_path"].as_str()?).parent()?;
            // `git+https://…?rev=main#<commit>`, where it is from git.
            let commit = found["source"].as_str().and_then(|it| it.split_once('#'));
            let commit = commit.map(|(_, commit)| commit.to_owned());
            Some((folder.to_path_buf(), commit))
        })
        .ok_or_else(|| format!("cargo does not say where it keeps {what}"))
}

/// What to ask for, in place of what holds nothing for a project.
fn instead() -> String {
    format!(
        "The first release that a project can take is {FIRST}, with --tag. --rev takes a commit, \
         such as the newest of main, which this prints:\n  \
         git ls-remote {REPOSITORY} refs/heads/main"
    )
}

/// The text of the file at `path` of the repository in `root`.
fn read(root: &Path, path: &str, packed: bool) -> Result<String, String> {
    let path = if packed {
        root.join(packed_path(path))
    } else {
        root.join(path)
    };
    fs::read_to_string(&path).map_err(|err| format!("could not read {}: {err}", path.display()))
}

/// Where in [`PACKED`] a package holds the repository's file at `path`.
pub(crate) fn packed_path(path: &str) -> PathBuf {
    let mut path = PathBuf::from(path);
    if path.ends_with("Cargo.toml") {
        path.as_mut_os_string().push(PACKED_MANIFEST);
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::Sample;

    const RECIPE: &str = "cargo-bento/template/recipe.toml";

    #[test]
    fn holds_what_a_project_is_made_of() {
        let sample = Sample::new();
        let release = sample.release().expect("a release");
        assert_eq!(release.version, "1.2.3");
        assert!(release.files.contains("docs/why.md"));
        // Without `.tmpl`, and without the recipe.
        assert_eq!(
            release.written.keys().collect::<Vec<_>>(),
            ["Cargo.toml", "EMPTY.md", "ORDERS.md", "README.md"]
        );
        assert_eq!(release.read("docs/why.md").as_deref(), Ok("# Why\n"));
        assert!(release.read("docs/gone.md").is_err());
    }

    /// CI makes and tries a project again when one of these changes: those
    /// that `cargo xtask affected` lists.
    #[test]
    fn a_change_to_what_a_project_is_made_of_calls_for_trying_one() {
        let root = checks::workspace_root();
        let packages = checks::affected::load(&root).expect("this workspace's packages");
        let release = Release::at(root.clone(), Source::Path(root)).expect("this checkout");
        let missed: Vec<&String> = release
            .inputs()
            .filter(|path| !checks::affected::affected(&packages, &[path.into()]).project)
            .collect();
        assert!(
            missed.is_empty(),
            "{RECIPE} names them: list them in PROJECT_FILES, in xtask/src/affected.rs, too: \
             {missed:?}"
        );
    }

    #[test]
    fn a_recipe_that_a_newer_command_reads_says_how_to_install_it() {
        let sample = Sample::new().with(RECIPE, "format = 2\nnew = true\n");
        let refused = sample.release().map(|_| ()).expect_err("another format");
        assert_eq!(
            refused,
            format!(
                "Bento v1.2.3 describes its projects in format 2, and this command, {}, reads \
                 format 1. Install the command of that release, then try again:\n  \
                 cargo install --locked --git {} --tag v1.2.3 cargo-bento",
                env!("CARGO_PKG_VERSION"),
                REPOSITORY,
            )
        );
    }

    #[test]
    fn says_what_is_wrong_with_a_release() {
        let too_old = format!(
            "Bento v1.2.3 has no cargo-bento/template/recipe.toml, which says what a project \
             starts with: it is from before this command. The first release that a project can \
             take is v0.5.0, with --tag. --rev takes a commit, such as the newest of main, which \
             this prints:\n  git ls-remote {REPOSITORY} refs/heads/main"
        );
        for (sample, why) in [
            (Sample::new().without(RECIPE), too_old.as_str()),
            (
                Sample::new().with(RECIPE, "format = 1\ntakes = []\n"),
                "cargo-bento/template/recipe.toml of Bento v1.2.3 is not right: it has an unknown \
                 key, `takes`",
            ),
            (
                Sample::new().with("Cargo.toml", "[workspace]\n"),
                "Bento's Cargo.toml has no version",
            ),
        ] {
            assert_eq!(sample.release().map(|_| ()), Err(why.to_owned()));
        }
    }

    /// The sample, with the package that has the guide.
    fn with_a_guide(text: &str) -> Sample {
        Sample::new()
            .with(
                "Cargo.toml",
                "[workspace.package]\nversion = \"1.2.3\"\n\n[workspace.dependencies]\n\
                 framework = { package = \"bento-framework\", path = \"framework\" }\n",
            )
            .with("framework/UPGRADE.md", text)
    }

    #[test]
    fn the_guide_is_in_the_package_that_holds_the_others() {
        let guide = "# Upgrade\n\n## 1.2.3\n\nOne deploy takes a project here from 1.1.0 or \
                     later.\n\nNothing to do, as [the reasons](../docs/why.md#a) say of `docs`.\n\n\
                     Nothing to do.\n";
        let sample = with_a_guide(guide);
        let release = sample.release().expect("a release");
        let read = release.guide().expect("a guide");
        let versions: Vec<_> = read.releases().map(|(version, _)| version).collect();
        assert_eq!(versions, [release.number().expect("a version")]);
        assert!(
            release
                .for_a_terminal(&read.sections[0].text)
                .contains(&format!(
                    "({REPOSITORY}/blob/v1.2.3/docs/why.md#a) say of `docs`"
                ))
        );
        let astray = "[a](gone.md)";
        assert_eq!(release.for_a_terminal(astray), astray);

        for (sample, why) in [
            (Sample::new(), "has no package bento-framework"),
            (
                with_a_guide(guide).without("framework/UPGRADE.md"),
                "it is from before `cargo bento update`",
            ),
            (
                with_a_guide("## 1.2.3\n\nIn another form.\n"),
                "The command of that release may, so install that one",
            ),
        ] {
            let refused = sample.release().expect("a release").guide();
            let refused = refused.map(|_| ()).expect_err(why);
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn a_release_holds_the_rules_that_edit_a_project() {
        let sample = Sample::new()
            .with("cargo-bento/codemods/1.2.0/b.yml", "")
            .with("cargo-bento/codemods/1.2.0/a.yml", "")
            .with("cargo-bento/codemods/1.2.0/README.md", "")
            .with("cargo-bento/codemods/1.2.3/c.yml", "");
        let release = sample.release().expect("a release");
        let folder = sample.root().join("cargo-bento/codemods/1.2.0");
        assert_eq!(
            release.codemods("1.2.0"),
            [folder.join("a.yml"), folder.join("b.yml")]
        );
        assert!(release.codemods("1.2").is_empty());
    }

    /// A package of crates.io has no git to ask, and may leave files out.
    #[test]
    fn a_package_lists_the_files_of_the_repository() {
        let sample = Sample::new();
        let packed = sample.root().join(PACKED);
        fs::create_dir(&packed).expect("a new folder");
        for (path, there) in [("Cargo.toml", "Cargo.toml.packed"), (RECIPE, RECIPE)] {
            let to = packed.join(there);
            fs::create_dir_all(to.parent().expect("a folder")).expect("make the folder");
            fs::copy(sample.root().join(path), to).expect("copy the file");
        }
        let listed = format!("Cargo.toml\n{RECIPE}\ndocs/why.md\n");
        fs::write(sample.root().join("repository.txt"), listed).expect("write the list");

        let source = Source::CratesIo("1.2.3".to_owned());
        let release = Release::at(packed, source).expect("a release");
        assert_eq!(release.version, "1.2.3");
        assert_eq!(
            release.files.iter().collect::<Vec<_>>(),
            ["Cargo.toml", RECIPE, "docs/why.md"]
        );
        // What it lists, but does not hold.
        assert!(release.read("docs/why.md").is_err());
    }
}
