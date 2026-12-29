//! The lockfile of a project, which starts from Bento's, and follows it: each
//! crate that both use has the version that Bento was tested with, unless the
//! project moved it itself.

use std::{collections::BTreeSet, fs, io, path::Path, process::Command};

use crate::release::Release;

pub const LOCKFILE: &str = "Cargo.lock";

/// What a person runs for [`settle`].
pub const SETTLE: &str = "cargo update --workspace";

/// How each package starts in a lockfile.
const PACKAGE: &str = "[[package]]\n";

/// The lockfile of the project in `folder`, with the line ends that Cargo
/// gives it: git may have given it those of Windows.
pub fn read(folder: &Path) -> io::Result<String> {
    let text = fs::read_to_string(folder.join(LOCKFILE))?;
    Ok(text.replace("\r\n", "\n"))
}

/// Writes the lockfile of the project in `folder`, whose other files are
/// there.
pub fn write(release: &Release, folder: &Path) -> Result<(), String> {
    save(folder, &release.read(LOCKFILE)?)?;
    settle(checks::cargo(folder))
}

/// Brings into the lockfile of the project in `folder` what the one of the
/// release `newer` changes of `older`'s. Cargo has yet to make it whole
/// ([`settle`]), and reads the project's manifests for that.
pub fn follow(older: &Release, newer: &Release, folder: &Path) -> Result<(), String> {
    // A project without one gets one from what Cargo finds.
    let Ok(ours) = read(folder) else {
        return Ok(());
    };
    let merged = merged(&older.read(LOCKFILE)?, &newer.read(LOCKFILE)?, &ours);
    save(folder, &merged)
}

/// Makes the lockfile of the project in `folder` whole, whose manifest names a
/// package of `release` that was not a member before. What the tests of that
/// one need alone comes in the version that Bento was tested with, and what
/// the project has stays.
pub fn join(release: &Release, folder: &Path) -> Result<(), String> {
    if let Ok(ours) = read(folder) {
        save(folder, &merged("", &release.read(LOCKFILE)?, &ours))?;
    }
    settle(checks::cargo(folder))
}

fn save(folder: &Path, text: &str) -> Result<(), String> {
    let path = folder.join(LOCKFILE);
    fs::write(&path, text).map_err(|err| format!("could not write {}: {err}", path.display()))
}

/// Has `cargo`, which is to run in a project, make its lockfile whole: the
/// command [`SETTLE`].
pub fn settle(mut cargo: Command) -> Result<(), String> {
    // Cargo keeps every version that it finds there and the project needs,
    // drops the rest, and adds where Bento's own packages come from.
    let locked = cargo
        .args(["update", "--workspace", "--quiet"])
        .status()
        .map_err(|err| format!("could not run cargo: {err}"))?;
    if locked.success() {
        Ok(())
    } else {
        Err("cargo could not lock the project's dependencies, and says why above".to_owned())
    }
}

/// `ours`, a project's lockfile, with what `newer`, Bento's at a release,
/// changes of `older`, Bento's at the release that the project has.
///
/// A version that is in `older` too came from there: it gives way to the one
/// of `newer` that is compatible with it. One that the project chose itself
/// stays. What `newer` alone has comes in, for Cargo to find when it needs
/// it: what it does not need, it drops.
fn merged(older: &str, newer: &str, ours: &str) -> String {
    let (_, older) = packages(older);
    let (_, newer) = packages(newer);
    let (head, ours) = packages(ours);
    // Bento's own packages are of its folders there, and have no source.
    let theirs: Vec<Package<'_>> = newer.into_iter().filter(|it| it.source.is_some()).collect();

    let mut kept: Vec<Package<'_>> = ours
        .into_iter()
        .map(|package| {
            let from_the_release = older.iter().any(|it| it.id() == package.id());
            let theirs = theirs.iter().filter(|it| it.takes_the_place_of(&package));
            let theirs = theirs.max_by_key(|it| it.number());
            match theirs {
                // The same version may use other versions of what it needs in
                // the project, which is the project's to say.
                Some(theirs) if from_the_release && theirs.version != package.version => {
                    theirs.clone()
                }
                _ => package,
            }
        })
        .collect();
    for package in theirs {
        let new = !older.iter().any(|it| it.id() == package.id());
        if new && !kept.iter().any(|it| it.takes_the_place_of(&package)) {
            kept.push(package);
        }
    }

    kept.sort_by(|a, b| (a.name, a.number()).cmp(&(b.name, b.number())));
    let mut written = BTreeSet::new();
    let mut text = head.trim_end().to_owned();
    for package in &kept {
        // Two of the older's may give way to one of the newer's.
        if written.insert(package.text.trim_end()) {
            text.push_str("\n\n");
            text.push_str(PACKAGE);
            text.push_str(package.text.trim_end());
        }
    }
    text.push('\n');
    text
}

/// One package of a lockfile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package<'a> {
    pub name: &'a str,
    pub version: &'a str,
    /// Where it is from. A package of the workspace, or of a folder, has none.
    pub source: Option<&'a str>,
    /// What follows its header.
    text: &'a str,
}

impl<'a> Package<'a> {
    fn id(&self) -> (&'a str, &'a str, Option<&'a str>) {
        (self.name, self.version, self.source)
    }

    /// Whether Cargo gives this one to who asks for `other`: one of the same
    /// name and source, whose version is compatible with it.
    fn takes_the_place_of(&self, other: &Self) -> bool {
        let same = self.name == other.name && self.source == other.source;
        same && (self.version == other.version
            || self.line().is_some_and(|line| Some(line) == other.line()))
    }

    /// The three numbers of its version.
    fn number(&self) -> [u64; 3] {
        let release = self.version.split(['-', '+']).next().unwrap_or_default();
        let mut numbers = release.split('.').map(|it| it.parse().unwrap_or(0));
        [(); 3].map(|()| numbers.next().unwrap_or(0))
    }

    /// The versions that are compatible with its own: those with the same
    /// first number that is not 0. None for one before a release, such as
    /// `1.0.0-rc.1`, which stands for itself alone.
    fn line(&self) -> Option<[u64; 3]> {
        if self.version.split('+').next()?.contains('-') {
            return None;
        }
        Some(match self.number() {
            [0, 0, patch] => [0, 0, patch],
            [0, minor, _] => [0, minor, 0],
            [major, ..] => [major, 0, 0],
        })
    }
}

/// What stands above the first package of the lockfile `text`, and each
/// package.
pub fn packages(text: &str) -> (&str, Vec<Package<'_>>) {
    let mut parts = text.split(PACKAGE);
    let head = parts.next().unwrap_or_default();
    let packages = parts
        .filter_map(|text| {
            let value = |key: &str| {
                let mut lines = text.lines();
                lines.find_map(|line| {
                    line.strip_prefix(key)?
                        .strip_prefix(" = \"")?
                        .strip_suffix('"')
                })
            };
            Some(Package {
                name: value("name")?,
                version: value("version")?,
                source: value("source"),
                text,
            })
        })
        .collect();
    (head, packages)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "# This file is automatically @generated by Cargo.\nversion = 4\n";

    /// A lockfile of `packages`: a name, a version, and whether it is from
    /// crates.io.
    fn lock(packages: &[(&str, &str, bool)]) -> String {
        let mut text = HEAD.to_owned();
        for (name, version, outside) in packages {
            text.push_str(&format!(
                "\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n"
            ));
            if *outside {
                text.push_str("source = \"registry+index\"\nchecksum = \"0a\"\n");
            }
        }
        text
    }

    #[test]
    fn follows_the_release_where_the_project_chose_nothing_itself() {
        let older = lock(&[
            ("anyhow", "1.0.1", true),
            ("axum", "0.8.1", true),
            ("bento-kernel", "0.5.0", false),
            ("gone", "1.0.0", true),
            ("same", "1.0.0", true),
            ("serde", "1.0.1", true),
            ("syn", "1.0.1", true),
            ("syn", "2.0.1", true),
        ]);
        let newer = lock(&[
            ("anyhow", "1.0.5", true),
            ("axum", "0.9.0", true),
            ("bento-kernel", "0.6.0", false),
            ("new", "3.0.0", true),
            ("same", "1.0.0", true),
            ("serde", "1.0.5", true),
            ("syn", "1.0.1", true),
            ("syn", "2.0.5", true),
        ]);
        let ours = lock(&[
            // As Bento had them, one of two versions among them.
            ("anyhow", "1.0.1", true),
            ("axum", "0.8.1", true),
            ("gone", "1.0.0", true),
            ("same", "1.0.0", true),
            ("syn", "2.0.1", true),
            // Moved by the project, and its own.
            ("serde", "1.0.9", true),
            ("mine", "1.0.0", true),
            ("server", "0.1.0", false),
        ]);
        assert_eq!(
            merged(&older, &newer, &ours),
            lock(&[
                ("anyhow", "1.0.5", true),
                // Cargo keeps the one that the project's manifest asks for.
                ("axum", "0.8.1", true),
                ("axum", "0.9.0", true),
                ("gone", "1.0.0", true),
                ("mine", "1.0.0", true),
                ("new", "3.0.0", true),
                ("same", "1.0.0", true),
                ("serde", "1.0.9", true),
                ("server", "0.1.0", false),
                ("syn", "2.0.5", true),
            ])
        );
    }

    #[test]
    fn a_version_gives_way_to_a_compatible_one_alone() {
        let package = |version| Package {
            name: "it",
            version,
            source: Some("registry+index"),
            text: "",
        };
        let takes = |new, old| package(new).takes_the_place_of(&package(old));
        assert!(takes("1.2.0", "1.0.9+deprecated"));
        assert!(takes("0.3.4", "0.3.1"));
        assert!(takes("1.0.0-rc.1", "1.0.0-rc.1"));
        for (new, old) in [
            ("2.0.0", "1.0.0"),
            ("0.4.0", "0.3.1"),
            ("0.0.2", "0.0.1"),
            ("1.0.0-rc.2", "1.0.0-rc.1"),
            ("1.0.0", "1.0.0-rc.1"),
        ] {
            assert!(!takes(new, old), "{new} for {old}");
        }
        let elsewhere = Package {
            source: Some("git+https://example.com"),
            ..package("1.0.0")
        };
        assert!(!elsewhere.takes_the_place_of(&package("1.0.0")));
    }

    #[test]
    fn a_crate_of_the_same_version_keeps_what_it_uses_in_the_project() {
        let using = |version: &str| {
            let polling = lock(&[("polling", "3.12.0", true)]);
            format!("{polling}dependencies = [\n \"windows-sys {version}\",\n]\n")
        };
        let (theirs, ours) = (using("0.61.2"), using("0.101.0"));
        assert_eq!(merged(&theirs, &theirs, &ours), ours);
    }

    #[test]
    fn the_line_ends_of_windows_hide_no_package() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let text = lock(&[("a", "1.0.0", true), ("b", "1.0.0", false)]);
        let of_windows = text.replace('\n', "\r\n");
        fs::write(folder.path().join(LOCKFILE), of_windows).expect("write the file");
        assert_eq!(read(folder.path()).expect("the lockfile"), text);
    }

    #[test]
    fn what_changes_nothing_leaves_the_file_as_it_is() {
        let ours = lock(&[
            ("a", "1.0.0", true),
            ("b", "1.0.0", true),
            ("b", "2.0.0", true),
        ]);
        assert_eq!(merged(&ours, &ours, &ours), ours);
    }
}
