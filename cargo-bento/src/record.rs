//! What a project's root manifest records of how it was made and last
//! updated, in `[workspace.metadata.bento]`: the release that its files are
//! from, and the answers that `cargo bento new` was given.

use std::{
    fs,
    path::{Path, PathBuf},
};

use checks::upgrade::Version;
use toml_edit::{Document, Item, TableLike};

use crate::{manifest::at, project::Answers, source::Source};

/// The package that says which release of Bento a project uses: it holds each
/// of the others at its own version.
pub const FRAMEWORK: &str = "bento-framework";

/// Where a root manifest holds the record.
pub const RECORD: [&str; 3] = ["workspace", "metadata", "bento"];

/// A project built on Bento.
#[derive(Debug)]
pub struct Project {
    /// The folder of its root manifest.
    pub root: PathBuf,
    pub record: Record,
}

/// What it records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// The version of the release that its files are from.
    pub release: Version,
    /// Where that release is. The record names a commit, or a checkout; else
    /// it is where the manifest says that the packages are from.
    pub source: Source,
    pub answers: Answers,
}

impl Project {
    /// The project that `here` is in.
    pub fn find(here: &Path) -> Result<Self, String> {
        let mut workspace = None;
        for root in here.ancestors() {
            let path = root.join("Cargo.toml");
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let manifest = Document::parse(text)
                .map_err(|err| format!("could not read {}: {err}", path.display()))?;
            let manifest = manifest.as_table();
            if at(manifest, &RECORD).is_some() {
                let record =
                    Record::read(manifest).map_err(|why| format!("{} {why}", path.display()))?;
                return Ok(Self {
                    root: root.to_path_buf(),
                    record,
                });
            }
            if workspace.is_none() && manifest.contains_key("workspace") {
                workspace = Some(path);
            }
        }
        Err(match workspace {
            Some(path) => format!("{} {}", path.display(), unrecorded()),
            None => format!(
                "there is no project in {}: no Cargo.toml in it, or above it, has a [workspace]",
                here.display()
            ),
        })
    }
}

impl Record {
    /// Reads the record of `manifest`, a root's, and says what is wrong with
    /// it, for a sentence that starts with the manifest's name.
    fn read(manifest: &dyn TableLike) -> Result<Self, String> {
        let record = at(manifest, &RECORD);
        let value = |key| record?.get(key);
        let text = |key| value(key).and_then(Item::as_str);
        let Some(release) = text("release") else {
            return Err(unrecorded());
        };
        let release = Version::parse(release).ok_or_else(|| {
            format!("records {release:?} as its release, which is no version such as 0.5.0")
        })?;
        let answers = value("answers").and_then(Item::as_table_like);
        let answers = answers.and_then(|answers| {
            Some(Answers {
                name: answers.get("name")?.as_str()?.to_owned(),
                example: answers.get("example")?.as_bool()?,
            })
        });
        let answers = answers.ok_or_else(unrecorded)?;

        let source = match (text("path"), text("rev")) {
            (Some(path), _) => Source::Path(path.into()),
            (None, Some(commit)) => Source::Rev(commit.to_owned()),
            (None, None) if is_from_crates_io(manifest) => Source::CratesIo(release.to_string()),
            (None, None) => Source::release(release),
        };
        Ok(Self {
            release,
            source,
            answers,
        })
    }

    /// Which release the dependencies of `text`, a root manifest, ask for by
    /// now, if they name one: something else than this command may have moved
    /// them.
    pub fn asked_for(text: &str) -> Option<Version> {
        let manifest = Document::parse(text).ok()?;
        let entry = framework(manifest.as_table())?;
        let value = |key| entry.as_table_like()?.get(key)?.as_str();
        let version = value("tag")
            .or_else(|| value("version"))
            .or(entry.as_str())?;
        Version::parse(version.trim_start_matches(['v', '=', '^', '~', ' ']))
    }

    /// What `text`, a root manifest, records as its release, if anything.
    pub fn release_of(text: &str) -> Option<Version> {
        let manifest = Document::parse(text).ok()?;
        let record = at(manifest.as_table(), &RECORD)?;
        Version::parse(record.get("release")?.as_str()?)
    }
}

/// The entry of the framework in `manifest`, a root's.
fn framework(manifest: &dyn TableLike) -> Option<&Item> {
    let dependencies = at(manifest, &["workspace", "dependencies"])?;
    let mut entries = dependencies.iter();
    let named = |(key, entry): &(&str, &Item)| {
        let package = entry.as_table_like().and_then(|entry| entry.get("package"));
        package.and_then(Item::as_str).unwrap_or(key) == FRAMEWORK
    };
    entries.find(named).map(|(_, entry)| entry)
}

/// Whether `manifest`, a root's, names the framework by its version alone.
fn is_from_crates_io(manifest: &dyn TableLike) -> bool {
    framework(manifest).is_some_and(|entry| match entry.as_table_like() {
        Some(entry) => {
            entry.contains_key("version")
                && !entry.contains_key("git")
                && !entry.contains_key("path")
        }
        None => entry.is_str(),
    })
}

/// What a manifest without a whole record lacks, and how to write it.
fn unrecorded() -> String {
    format!(
        "does not say which release of Bento the project's files are from, and what \
         `cargo {} new` was told when it wrote them. Say both there, as below, with the release \
         that the files are most like, and commit it. Then run this again:\n\n  \
         [workspace.metadata.bento]\n  \
         release = \"0.5.0\"\n  \
         answers = {{ name = \"my-api\", example = false }}",
        env!("CARGO_PKG_NAME").trim_start_matches("cargo-"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(manifest: &str) -> Result<Record, String> {
        let manifest = Document::parse(manifest).expect("a manifest");
        Record::read(manifest.as_table())
    }

    fn of(source: Source) -> Record {
        Record {
            release: Version::parse("0.5.1").expect("a version"),
            source,
            answers: Answers {
                name: "shop".to_owned(),
                example: true,
            },
        }
    }

    const WHOLE: &str = "[workspace.metadata.bento]\nrelease = \"0.5.1\"\n\
                          answers = { name = \"shop\", example = true }\n";

    #[test]
    fn a_project_is_from_a_tag_a_commit_or_a_registry() {
        let framework = |place: &str| {
            format!(
                "[workspace.dependencies]\n\
                 framework = {{ package = \"bento-framework\", {place} }}\n\n{WHOLE}"
            )
        };
        // Whatever tag the manifest names by now.
        let git = framework("git = \"https://example.com\", tag = \"v0.7.0\"");
        assert_eq!(record(&git), Ok(of(Source::Tag("v0.5.1".to_owned()))));
        // One may say both, and Cargo takes it from git.
        let both =
            framework("version = \"0.5.1\", git = \"https://example.com\", tag = \"v0.5.1\"");
        assert_eq!(record(&both), Ok(of(Source::Tag("v0.5.1".to_owned()))));
        let registry = framework("version = \"0.5.1\"");
        assert_eq!(
            record(&registry),
            Ok(of(Source::CratesIo("0.5.1".to_owned())))
        );
        assert_eq!(
            record(&format!("{git}rev = \"0a1b2c\"\n")),
            Ok(of(Source::Rev("0a1b2c".to_owned())))
        );
        assert_eq!(
            record(&format!("{git}path = \"/work/bento\"\n")),
            Ok(of(Source::Path("/work/bento".into())))
        );
    }

    #[test]
    fn what_the_manifest_asks_for_may_be_another_release_than_the_record_says() {
        let asked = |entry: &str| {
            let text = format!("[workspace.dependencies]\n{entry}\n\n{WHOLE}");
            Record::asked_for(&text).map(|version| version.to_string())
        };
        for entry in [
            "framework = { package = \"bento-framework\", git = \"it\", tag = \"v0.7.0\" }",
            "bento-framework = \"=0.7.0\"",
            "bento-framework = { version = \"0.7.0\", default-features = false }",
        ] {
            assert_eq!(asked(entry).as_deref(), Some("0.7.0"), "{entry}");
        }
        for entry in [
            "framework = { package = \"bento-framework\", git = \"it\", rev = \"0a1b\" }",
            "framework = \"0.7.0\"",
        ] {
            assert_eq!(asked(entry), None, "{entry}");
        }
    }

    #[test]
    fn a_project_without_a_whole_record_is_told_what_to_write() {
        for manifest in [
            "[workspace.metadata.bento.inner-crates]\n",
            "[workspace.metadata.bento]\nrelease = \"0.5.1\"\n",
            "[workspace.metadata.bento]\nrelease = \"0.5.1\"\nanswers = { name = \"shop\" }\n",
        ] {
            let refused = record(manifest).expect_err(manifest);
            assert!(refused.contains("answers = { name ="), "{refused}");
        }
        let refused = record(&WHOLE.replace("0.5.1", "v0.5")).expect_err("no version");
        assert!(refused.contains("no version such as"), "{refused}");
    }

    #[test]
    fn finds_the_project_from_any_folder_of_it() {
        let here = tempfile::tempdir().expect("a temporary folder");
        let member = here.path().join("modules/orders/domain/src");
        fs::create_dir_all(&member).expect("make the folder");
        let none = || {
            let refused = Project::find(&member).expect_err("no project");
            assert!(refused.contains("there is no project in"), "{refused}");
        };
        none();

        let package = member.parent().expect("a folder").join("Cargo.toml");
        fs::write(package, "[package]\nname = \"orders-domain\"\n").expect("write a manifest");
        none();
        fs::write(here.path().join("Cargo.toml"), "[workspace]\n").expect("write a manifest");
        let refused = Project::find(&member).expect_err("no record");
        assert!(refused.contains("does not say which release"), "{refused}");

        fs::write(here.path().join("Cargo.toml"), WHOLE).expect("write a manifest");
        let project = Project::find(&member).expect("a project");
        assert_eq!(project.root, here.path());
        assert_eq!(project.record, of(Source::Tag("v0.5.1".to_owned())));

        fs::write(here.path().join("Cargo.toml"), "<<<<<<< ours\n").expect("write a manifest");
        let refused = Project::find(&member).expect_err("conflict marks");
        assert!(refused.contains("could not read"), "{refused}");
    }
}
