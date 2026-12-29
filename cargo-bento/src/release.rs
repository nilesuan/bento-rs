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

use serde_json::Value;

use crate::{
    manifest::Manifest,
    recipe::{FORMAT, Recipe, Unusable, holds},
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
        let (root, source) = match source {
            Source::Path(root) => (root.clone(), Source::Path(root)),
            source => fetch(source, near)?,
        };
        Self::at(root, source)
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
            .chain([format!("{COMMAND}/template")])
            .collect();
        self.files.iter().filter(move |path| holds(&listed, path))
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

/// Has Cargo fetch the repository that `source` names, and says where it is.
/// A commit gets its one name that lasts, the whole of its hash, whatever it
/// was asked for by.
///
/// Cargo fetches what a package depends on, so one is made for that, and then
/// asked for where the dependency is.
fn fetch(source: Source, near: &Path) -> Result<(PathBuf, Source), String> {
    let failed = |err: std::io::Error| format!("could not make a temporary folder: {err}");
    let package = if source.packed() { COMMAND } else { SMALLEST };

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
    let (folder, commit) = metadata["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|found| found["name"] == package)
        .and_then(|found| {
            let folder = Path::new(found["manifest_path"].as_str()?).parent()?;
            // `git+https://…?rev=main#<commit>`, where it is from git.
            let commit = found["source"].as_str().and_then(|it| it.split_once('#'));
            Some((folder, commit.map(|(_, commit)| commit.to_owned())))
        })
        .ok_or_else(|| format!("cargo does not say where it keeps {what}"))?;

    let root = if source.packed() {
        folder.join(PACKED)
    } else {
        folder
            .ancestors()
            .find(|folder| folder.join("Cargo.lock").is_file())
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("found no Cargo.lock in or above {}", folder.display()))?
    };
    let source = match (source, commit) {
        (Source::Rev(_), Some(commit)) => Source::Rev(commit),
        (source, _) => source,
    };
    Ok((root, source))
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
