//! A package of Bento's that a project took over: which there are, and the
//! files that a copy starts with.
//!
//! Those follow from the release alone, whatever the project holds. So an
//! update makes the same files again for the release that a copy is of, and
//! those of a newer one, and merges what differs into the copy.

use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fs,
    path::Path,
};

use checks::agents::{AGENTS, CLAUDE};
use toml_edit::{Document, Item, TableLike};

use crate::{
    addresses::Addresses,
    manifest::at,
    merge::Files,
    release::{self, Release},
    source::{REPOSITORY, Source, quoted},
    standalone,
};

/// How each of Bento's packages is called, but the command.
const BENTOS: &str = "bento-";

/// The registry that a root manifest patches where a project takes Bento from
/// there.
pub const REGISTRY: &str = "crates-io";

/// What a root manifest patches where a project takes Bento from `source`: a
/// copy stands for a package from there, and from nowhere else.
pub fn place(source: &Source) -> &'static str {
    if source.packed() {
        REGISTRY
    } else {
        REPOSITORY
    }
}

/// What a project gets no copy of: Bento's own instructions to who works in
/// its repository, which name what is there. A project's checks refuse any
/// that its own AGENTS.md does not lead to.
const LEFT_OUT: [&str; 2] = [AGENTS, CLAUDE];

const MANIFEST: &str = "Cargo.toml";

/// The licence that a project has a copy under, which asks to stay with it.
pub(crate) const LICENCE: &str = "LICENSE";

/// The manifest that a package's author wrote, as Cargo names it in what it
/// publishes, beside the one that it writes itself.
const WRITTEN: &str = "Cargo.toml.orig";

/// What else Cargo adds to a package that it publishes, or unpacks.
const ADDED: [&str; 4] = [
    ".cargo-checksum.json",
    ".cargo-ok",
    ".cargo_vcs_info.json",
    "Cargo.lock",
];

/// The packages that the project in `root` took over, each with the folder of
/// its copy: those that its root manifest puts in the place of Bento's.
pub fn taken(root: &Path) -> Result<BTreeMap<String, String>, String> {
    taken_from(root, &[REPOSITORY, REGISTRY])
}

/// Those that it puts in the place of the packages from one of `places`.
fn taken_from(root: &Path, places: &[&str]) -> Result<BTreeMap<String, String>, String> {
    let path = root.join(MANIFEST);
    let text = fs::read_to_string(&path).map_err(|err| err.to_string());
    let manifest = text.and_then(|text| Document::parse(text).map_err(|err| err.to_string()));
    let manifest = manifest.map_err(|err| format!("could not read {}: {err}", path.display()))?;
    Ok(places
        .iter()
        .filter_map(|from| at(manifest.as_table(), &["patch", from]))
        .flat_map(TableLike::iter)
        .filter_map(|(key, entry)| {
            let value = |key| entry.as_table_like()?.get(key).and_then(Item::as_str);
            let package = value("package").unwrap_or(key);
            let folder = value("path")?.trim_end_matches('/');
            package
                .starts_with(BENTOS)
                .then(|| (package.to_owned(), folder.to_owned()))
        })
        .collect())
}

/// Refuses to take the project in `root` to `source`, where its copies would no
/// longer stand for Bento's packages: Cargo would build the program without
/// them, and only warn.
pub fn refuse_to_lose(root: &Path, source: &Source) -> Result<(), String> {
    let to = place(source);
    let from = if to == REGISTRY { REPOSITORY } else { REGISTRY };
    let taken = taken_from(root, &[from])?;
    if taken.is_empty() {
        return Ok(());
    }
    let named: Vec<&str> = taken.keys().map(String::as_str).collect();
    let table = |place: &str| match place {
        REGISTRY => format!("[patch.{place}]"),
        place => format!("[patch.{}]", quoted(place)),
    };
    Err(format!(
        "the project took over {}, and its root Cargo.toml has the copies stand for what comes \
         from {from} alone, with {}. {} comes from elsewhere, so the program would be built \
         without them. Move their lines below {}, commit that, then run this again",
        named.join(", "),
        table(from),
        source.describe(),
        table(to),
    ))
}

/// The folder that `package` has in the repository, and in a project that took
/// it over.
pub fn folder(release: &Release, package: &str) -> Result<String, String> {
    let packages = release.manifest.packages();
    match packages.get(package) {
        Some(folder) => Ok(folder.to_string_lossy().into_owned()),
        None => Err(unknown(
            package,
            &release.source.describe(),
            packages.keys(),
        )),
    }
}

/// What an update merges into the packages that the project in `root` took
/// over: the files of each as `older` has them, which the copy is of, and as
/// `newer` does.
pub fn copies(root: &Path, older: &Release, newer: &Release) -> Result<[Files; 2], String> {
    let mut both = [Files::new(), Files::new()];
    let packages = newer.manifest.packages();
    for (package, to) in taken(root)? {
        if !packages.contains_key(&package) {
            return Err(format!(
                "the project took {package} over, in {to}, and {} has it no more. Give the \
                 package a name of your own if you still need it, or delete it, and take its \
                 line out of the [patch] in Cargo.toml. Commit that, then run this again",
                newer.source.describe()
            ));
        }
        for (files, release) in both.iter_mut().zip([older, newer]) {
            files.extend(self::files(release, &package, &to, root)?);
        }
    }
    Ok(both)
}

/// The files that a copy of `package` starts with in the folder `to` of a
/// project on `release`, by their paths from the project's root. Cargo runs in
/// `near`, where it has to fetch the package.
pub fn files(release: &Release, package: &str, to: &str, near: &Path) -> Result<Files, String> {
    let folder = folder(release, package)?;
    let mut files = if release.source.packed() {
        published(&release::folder_of(package, &release.source, near)?)
    } else {
        of_the_repository(release, &folder)
    }?;
    files.retain(|path, _| !LEFT_OUT.contains(&path.rsplit('/').next().unwrap_or(path)));
    if release.files.contains(LICENCE)
        && let Entry::Vacant(place) = files.entry(LICENCE.to_owned())
    {
        place.insert(release.read(LICENCE)?);
    }

    let manifest = files.get_mut(MANIFEST);
    let manifest = manifest.ok_or_else(|| format!("{package} has no {MANIFEST}"))?;
    *manifest = standalone::manifest(manifest, &release.manifest, &release.source)
        .map_err(|why| format!("could not make {MANIFEST} for a copy of {package}: {why}"))?;

    // What a document links to, if the package has it not, is at the release:
    // the project may have a file of that name, but not that one.
    let own: BTreeSet<String> = files
        .keys()
        .map(|path| format!("{folder}/{path}"))
        .collect();
    let addresses = Addresses {
        project: &own,
        repository: &release.files,
        url: REPOSITORY,
        reference: &release.source.reference(&release.version),
    };
    files
        .into_iter()
        .map(|(path, text)| {
            let text = if path.ends_with(".md") {
                let addressed = addresses.in_markdown(&format!("{folder}/{path}"), &text);
                addressed.map_err(|why| format!("could not make {path} of {package}: {why}"))?
            } else {
                text
            };
            Ok((format!("{to}/{path}"), text))
        })
        .collect()
}

/// The files in `folder` of the repository, by their paths from there, without
/// those of a package below it, which Cargo leaves out of this one too.
fn of_the_repository(release: &Release, folder: &str) -> Result<Files, String> {
    let start = format!("{folder}/");
    let own = |path: &str| {
        let below = |(at, _): (usize, &str)| {
            at > folder.len()
                && release
                    .files
                    .contains(&format!("{}/{MANIFEST}", &path[..at]))
        };
        !path.match_indices('/').any(below)
    };
    release
        .files
        .range(start.clone()..)
        .take_while(|path| path.starts_with(&start))
        .filter(|path| own(path))
        .map(|path| Ok((path[start.len()..].to_owned(), release.read(path)?)))
        .collect()
}

/// The files of the package that Cargo unpacked in `folder`, by their paths
/// from there, as its author wrote them.
fn published(folder: &Path) -> Result<Files, String> {
    let mut files = Files::new();
    read_all(folder, "", &mut files)?;
    let manifest = files
        .remove(WRITTEN)
        .ok_or_else(|| format!("{} has no {WRITTEN}", folder.display()))?;
    files.insert(MANIFEST.to_owned(), manifest);
    files.retain(|path, _| !ADDED.contains(&path.as_str()));
    Ok(files)
}

/// Adds to `files` each file in `at`, a path below `folder` that ends with
/// `/`, or nothing.
fn read_all(folder: &Path, at: &str, files: &mut Files) -> Result<(), String> {
    let failed = |path: &str, err: std::io::Error| {
        format!("could not read {}: {err}", folder.join(path).display())
    };
    for entry in fs::read_dir(folder.join(at)).map_err(|err| failed(at, err))? {
        let entry = entry.map_err(|err| failed(at, err))?;
        let path = format!("{at}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            read_all(folder, &format!("{path}/"), files)?;
        } else {
            let text = fs::read_to_string(entry.path()).map_err(|err| failed(&path, err))?;
            files.insert(path, text);
        }
    }
    Ok(())
}

/// Says that `release` has no package called `asked`, and which there are: those
/// whose names have the most words of it, or all.
fn unknown<'a>(
    asked: &str,
    release: &str,
    packages: impl Iterator<Item = &'a String> + Clone,
) -> String {
    let words: Vec<&str> = asked
        .split(['-', '_'])
        .filter(|word| !word.is_empty() && !BENTOS.starts_with(word))
        .collect();
    let shared = |package: &str| {
        let has = |word: &&&str| package.split('-').any(|part| part.starts_with(**word));
        words.iter().filter(has).count()
    };
    let most = packages.clone().map(|it| shared(it)).max().unwrap_or(0);
    let close: Vec<&str> = packages
        .map(String::as_str)
        .filter(|package| shared(package) == most)
        .collect();
    let those = if most == 0 {
        "It has"
    } else {
        "Do you mean one of these?"
    };
    format!(
        "{release} has no package called {asked}. {those}\n  {}",
        close.join("\n  ")
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::sample::Sample;

    /// A repository with a package that has a document, instructions to who
    /// works on it, and a package of its own below it.
    fn sample() -> Sample {
        let manifest = "[package]\nname = \"sample-kernel\"\nversion.workspace = true\n\
                        edition.workspace = true\n\n[dependencies]\nuuid.workspace = true\n\n\
                        [lints]\nworkspace = true\n";
        [
            ("Cargo.toml", manifest),
            ("src/lib.rs", "//! As docs/why.md says.\n"),
            (
                "README.md",
                "[Why](../../docs/why.md), and [how](src/lib.rs).\n",
            ),
            ("AGENTS.md", "Rules of the repository.\n"),
            ("CLAUDE.md", "@AGENTS.md\n"),
            ("fuzz/Cargo.toml", "[package]\nname = \"fuzz\"\n"),
            ("fuzz/src/main.rs", "fn main() {}\n"),
        ]
        .iter()
        .fold(
            Sample::new().with("LICENSE", "Keep this.\n"),
            |sample, (path, text)| sample.with(&format!("shared/kernel/{path}"), text),
        )
    }

    /// Those that a copy of it has in the folder `to`.
    fn copied(to: &str) -> Files {
        let manifest = "[package]\nname = \"sample-kernel\"\nversion = \"1.2.3\"\n\
                        edition = \"2024\"\n\n[dependencies]\nuuid = \"1.29.3\"\n\n\
                        [lints]\nworkspace = true\n";
        let why = format!("{REPOSITORY}/blob/v1.2.3/docs/why.md");
        let readme = format!("[Why]({why}), and [how](src/lib.rs).\n");
        [
            ("Cargo.toml", manifest),
            ("LICENSE", "Keep this.\n"),
            ("README.md", &readme),
            ("src/lib.rs", "//! As docs/why.md says.\n"),
        ]
        .map(|(path, text)| (format!("{to}/{path}"), text.to_owned()))
        .into()
    }

    #[test]
    fn a_copy_has_the_files_of_the_package_alone() {
        let sample = sample();
        let release = sample.release().expect("a release");
        // Where the repository has it, or elsewhere.
        for to in ["shared/kernel", "kernel"] {
            assert_eq!(
                files(&release, "sample-kernel", to, Path::new("")),
                Ok(copied(to))
            );
        }
    }

    /// The same package from crates.io, which a folder stands in for: Cargo
    /// publishes a manifest of its own, beside the one that was written.
    #[test]
    fn a_package_of_the_registry_has_the_same_files() {
        let sample = sample();
        let near = tempfile::tempdir().expect("a temporary folder");
        let write = |path: &str, text: &str| {
            let path = near.path().join(path);
            fs::create_dir_all(path.parent().expect("a folder")).expect("make the folder");
            fs::write(path, text).expect("write the file");
        };
        let release = sample.release().expect("a release");
        for path in &release.files {
            let text = release.read(path).expect("a text");
            // The files that a project is made of, as the command holds them.
            let there = if path.ends_with(MANIFEST) {
                format!("command/repository/{path}.packed")
            } else {
                format!("command/repository/{path}")
            };
            write(&there, &text);
            let own = path.strip_prefix("shared/kernel/");
            match own.filter(|path| !path.starts_with("fuzz/")) {
                Some(MANIFEST) => write(&format!("registry/kernel/{WRITTEN}"), &text),
                Some(path) => write(&format!("registry/kernel/{path}"), &text),
                None => {}
            }
        }
        let listed: Vec<&str> = release.files.iter().map(String::as_str).collect();
        write("command/repository.txt", &listed.join("\n"));
        write(
            "registry/kernel/Cargo.toml",
            "# Cargo's own.\n[package]\nname = \"sample-kernel\"\nversion = \"1.2.3\"\n\
             edition = \"2024\"\n",
        );
        for (path, text) in [
            (".cargo-checksum.json", "{\"files\":{}}"),
            (".cargo_vcs_info.json", "{}"),
            ("Cargo.lock", "version = 4\n"),
        ] {
            write(&format!("registry/kernel/{path}"), text);
        }
        write(
            "project/.cargo/config.toml",
            "[source.crates-io]\nreplace-with = \"here\"\n\n\
             [source.here]\ndirectory = \"../registry\"\n",
        );

        let source = Source::CratesIo("1.2.3".to_owned());
        let release = Release::at(near.path().join("command/repository"), source);
        let release = release.expect("a release");
        let near = near.path().join("project");
        assert_eq!(
            files(&release, "sample-kernel", "shared/kernel", &near),
            Ok(copied("shared/kernel"))
        );
    }

    /// Whatever `text`, a Rust file at `path` of a package, reads by a path
    /// that leads out of the package: from the package's folder, or from the
    /// file's own.
    fn leads_out(path: &str, text: &str) -> Vec<String> {
        let depth = path.matches('/').count();
        let from_here = ["include_str!(\"", "include_bytes!(\"", "#[path = \""];
        text.split('"')
            .skip(1)
            .step_by(2)
            .filter(|quoted| quoted.starts_with("/../"))
            .chain(from_here.iter().flat_map(|start| {
                let after = text.split(start).skip(1);
                after.filter_map(|rest| rest.split('"').next())
            }))
            .filter(|read| {
                let up = read.split('/').filter(|part| *part == "..").count();
                read.starts_with('/') || up > depth
            })
            .map(str::to_owned)
            .collect()
    }

    /// A project has none of the repository's other files, and runs the tests
    /// of the packages that it took over. Those that read Bento's documents
    /// are among the server's, which no project takes over.
    #[test]
    fn no_package_reads_a_file_of_the_repository_outside_of_itself() {
        assert_eq!(
            leads_out(
                "tests/a.rs",
                "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../docs/a.md\"); \
                 include_str!(\"../src/a.txt\"); include_str!(\"../../a.txt\"); \"../b\""
            ),
            ["/../docs/a.md", "../../a.txt"]
        );
        let root = checks::workspace_root();
        let release = Release::at(root.clone(), Source::Path(root)).expect("this checkout");
        // A project has an `xtask` of its own, where a copy of the checks would
        // have to be, so none takes those over.
        let packages = release.manifest.packages().into_iter();
        for (package, folder) in packages.filter(|(_, folder)| folder != Path::new("xtask")) {
            let folder = folder.to_string_lossy();
            for (path, text) in of_the_repository(&release, &folder).expect("its files") {
                if path.ends_with(".rs") {
                    let read = leads_out(&path, &text);
                    assert!(read.is_empty(), "{path} of {package} reads {read:?}");
                }
            }
        }
    }

    #[test]
    fn a_file_that_is_no_text_is_refused_by_its_name() {
        let sample = sample();
        fs::write(sample.root().join("shared/kernel/logo.png"), [0x89, 0xff]).expect("write it");
        let release = sample.release().expect("a release");
        let refused = files(&release, "sample-kernel", "kernel", Path::new(""));
        let why = refused.expect_err("no text");
        assert!(
            why.contains("logo.png: stream did not contain valid UTF-8"),
            "{why}"
        );
    }

    #[test]
    fn an_unknown_name_is_told_the_closest() {
        let names = [
            "bento-files-api",
            "bento-files-domain",
            "bento-jobs-api",
            "bento-kernel",
        ];
        let names: BTreeMap<String, PathBuf> =
            names.map(|name| (name.to_owned(), PathBuf::new())).into();
        let said = |asked| unknown(asked, "Bento v1.2.3", names.keys());
        for (asked, close) in [
            ("files_domain", &["bento-files-domain"][..]),
            (
                "bento-file-domains",
                &["bento-files-api", "bento-files-domain"],
            ),
            ("api", &["bento-files-api", "bento-jobs-api"]),
            ("bento-shared-kernel", &["bento-kernel"]),
        ] {
            assert_eq!(
                said(asked),
                format!(
                    "Bento v1.2.3 has no package called {asked}. Do you mean one of these?\n  {}",
                    close.join("\n  ")
                )
            );
        }
        assert_eq!(
            said("bento-mail"),
            "Bento v1.2.3 has no package called bento-mail. It has\n  bento-files-api\n  \
             bento-files-domain\n  bento-jobs-api\n  bento-kernel"
        );
    }

    #[test]
    fn a_project_says_which_packages_it_took() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let said = |text: &str| {
            fs::write(root.path().join(MANIFEST), text).expect("write the manifest");
            taken(root.path())
        };
        let kernel = [("bento-kernel".to_owned(), "shared/kernel".to_owned())];
        assert_eq!(
            said("[workspace]\nmembers = [\"shared/kernel\"]\n"),
            Ok([].into())
        );
        let git =
            format!("[patch.\"{REPOSITORY}\"]\nbento-kernel = {{ path = \"shared/kernel\" }}\n");
        assert_eq!(said(&git), Ok(kernel.clone().into()));
        // Another patch of the registry's is none of Bento's.
        let registry = "[patch.crates-io]\nserde = { path = \"serde\" }\n\n\
                        [patch.crates-io.kernel]\npackage = \"bento-kernel\"\n\
                        path = \"shared/kernel/\"\n";
        assert_eq!(said(registry), Ok(kernel.into()));
        assert!(said("<<<<<<< ours\n").is_err());
    }

    #[test]
    fn an_update_has_both_releases_of_a_copy_where_the_project_has_it() {
        let manifest = "[workspace.package]\nversion = \"1.2.3\"\n\n[workspace.dependencies]\n";
        let kernel = |folder: &str| {
            let named = format!("kernel = {{ package = \"bento-kernel\", path = {folder:?} }}\n");
            Sample::new()
                .with("Cargo.toml", &format!("{manifest}{named}"))
                .with(
                    &format!("{folder}/Cargo.toml"),
                    "[package]\nname = \"bento-kernel\"\n",
                )
        };
        // The newer release has it in another folder, and with another file.
        let (older, newer) = (kernel("shared/kernel"), kernel("kernel"));
        let newer = newer.with("kernel/src/lib.rs", "// New.\n");
        let gone = Sample::new().with("Cargo.toml", manifest);
        let [older, newer, gone] =
            [&older, &newer, &gone].map(|sample| sample.release().expect("a release"));

        let root = tempfile::tempdir().expect("a temporary folder");
        let patch = "[patch.crates-io]\nbento-kernel = { path = \"mine/kernel\" }\n";
        fs::write(root.path().join(MANIFEST), patch).expect("write the manifest");
        let both = copies(root.path(), &older, &newer).expect("the files of both");
        assert_eq!(
            both.map(|files| files.into_keys().collect::<Vec<_>>()),
            [
                vec!["mine/kernel/Cargo.toml"],
                vec!["mine/kernel/Cargo.toml", "mine/kernel/src/lib.rs"]
            ]
        );
        let refused = copies(root.path(), &older, &gone).expect_err("it is gone");
        assert!(refused.contains("Bento v1.2.3 has it no more"), "{refused}");

        // A project that took nothing over has none.
        fs::write(root.path().join(MANIFEST), "[workspace]\n").expect("write the manifest");
        assert_eq!(
            copies(root.path(), &older, &gone),
            Ok([Files::new(), Files::new()])
        );
    }

    /// A copy stands for what comes from one place.
    #[test]
    fn a_project_that_moves_to_another_place_keeps_its_copies() {
        let project = tempfile::tempdir().expect("a temporary folder");
        let refused = |patches: &str, source: Source| {
            fs::write(project.path().join(MANIFEST), patches).expect("write the manifest");
            refuse_to_lose(project.path(), &source).err()
        };
        let of = |place: &str| {
            format!("[patch.{place}]\nbento-kernel = {{ path = \"shared/kernel\" }}\n")
        };
        let (git, registry) = (of(&quoted(REPOSITORY)), of(REGISTRY));
        let tag = || Source::Tag("v1.2.3".to_owned());
        let packed = || Source::CratesIo("1.2.3".to_owned());
        assert_eq!(refused(&git, tag()), None);
        assert_eq!(refused(&registry, packed()), None);
        assert_eq!(refused("", tag()), None);
        for (patches, source, from, to) in [
            (&git, packed(), quoted(REPOSITORY), REGISTRY.to_owned()),
            (&registry, tag(), REGISTRY.to_owned(), quoted(REPOSITORY)),
        ] {
            let refused = refused(patches, source).expect("it would lose the copy");
            for said in [
                "took over bento-kernel",
                &format!("with [patch.{from}]"),
                &format!("Move their lines below [patch.{to}]"),
            ] {
                assert!(refused.contains(said), "{said}\n\n{refused}");
            }
        }
    }
}
