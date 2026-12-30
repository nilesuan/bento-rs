//! Has a project name a newer release where it names the one that it is on,
//! before anything is merged: its packages' source and the record in its
//! manifests, the addresses of Bento's files, and the sentences that say
//! which Bento it is.
//!
//! The older release's files are raised in the same way. So a line that only
//! names the release is the same on both sides, and conflicts with nothing,
//! whatever the project has next to it, and whoever changed it already, such
//! as `cargo update` or a bot.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Component, Path},
};

use toml_edit::{Document, Item, TableLike};

use crate::{
    edit::{self, Change, Said},
    manifest::at,
    merge::Files,
    project::{self, Answers, Named},
    record::RECORD,
    release::Release,
    source::{REPOSITORY, Source, quoted},
};

/// The keys that say where Cargo finds a package, of all that a dependency
/// may say.
const PLACE: [&str; 7] = ["git", "tag", "rev", "branch", "path", "version", "registry"];

/// The keys that say in the record where the project is, beside the release.
const NOTES: [&str; 2] = ["rev", "path"];

/// Where a manifest names what its crates need.
const DEPENDENCIES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

pub struct Raise {
    /// What says where each of Bento's packages is, by the package's name.
    places: BTreeMap<String, Said>,
    /// What the record says of the newer release: its version, and what is
    /// beside that, if anything is.
    record: Said,
    /// What names each release in an address on GitHub.
    references: [String; 2],
    /// The lines of each file that name the older release, and nothing newer
    /// than it changes, with what they are to say.
    lines: BTreeMap<String, HashMap<String, String>>,
}

impl Raise {
    /// From the release `older` to `newer`, in a project of `answers`. The
    /// older one's files are `base`.
    pub fn new(
        older: &Release,
        newer: &Release,
        answers: &Answers,
        base: &Files,
    ) -> Result<Self, String> {
        let named = Named::of(newer);
        // The older release's files, which name the newer one: no line that
        // differs says anything else.
        let renamed = project::files_named(older, answers, named)?;
        let lines = base
            .iter()
            .filter_map(|(path, text)| {
                let renamed = renamed.get(path)?;
                let same = text.lines().count() == renamed.lines().count();
                let lines: HashMap<String, String> = text
                    .lines()
                    .zip(renamed.lines())
                    .filter(|(old, new)| same && old != new)
                    .map(|(old, new)| (old.to_owned(), new.to_owned()))
                    .collect();
                (!lines.is_empty()).then(|| (path.clone(), lines))
            })
            .collect();

        let mut packages = older.manifest.packages();
        packages.extend(newer.manifest.packages());
        let places = packages
            .into_iter()
            .map(|(package, folder)| {
                let place = place(&newer.source, &package, &folder)?;
                Ok((package, place))
            })
            .collect::<Result<_, String>>()?;
        let mut record = vec![("release".to_owned(), quoted(&newer.version))];
        let note = newer.source.note();
        record.extend(note.map(|(key, value)| (key.to_owned(), value)));
        Ok(Self {
            places,
            record,
            references: [Named::of(older).reference(), named.reference()],
            lines,
        })
    }

    /// The text of the project's file at `path`, which names the newer
    /// release where it named the older.
    pub fn text(&self, path: &str, text: &str) -> String {
        let text = match self.lines.get(path) {
            // A manifest is read as one, since a project adds to its lines.
            Some(lines) if !is_manifest(path) => text
                .split_inclusive('\n')
                .map(|line| {
                    let said = line.trim_end_matches('\n');
                    match lines.get(said) {
                        Some(new) => format!("{new}{}", &line[said.len()..]),
                        None => line.to_owned(),
                    }
                })
                .collect(),
            _ => text.to_owned(),
        };
        // One that it cannot do so to stays as it is, for [`Self::manifest`]
        // to say so.
        let raised = is_manifest(path).then(|| self.manifest(path, &text));
        self.addresses(&raised.and_then(Result::ok).unwrap_or(text))
    }

    /// `text`, the project's `Cargo.toml` at `path`, with the place of each of
    /// Bento's packages, wherever the manifest found it until now, and with
    /// the record, if it has one. One that cannot be read stays as it is.
    pub fn manifest(&self, path: &str, text: &str) -> Result<String, String> {
        let Ok(document) = Document::parse(text) else {
            return Ok(text.to_owned());
        };
        let root = document.as_table();
        let mut changes = Vec::new();
        for keys in dependency_tables(root) {
            for (key, item) in at(root, &keys).into_iter().flat_map(TableLike::iter) {
                let entry = item.as_table_like();
                let package = entry.and_then(|entry| entry.get("package"));
                let package = package.and_then(Item::as_str).unwrap_or(key);
                // A version alone, as `cargo add` writes it, is from outside.
                let from_outside = entry.map_or(item.is_str(), |it| is_from_outside(path, it));
                if let Some(said) = self.places.get(package).filter(|_| from_outside) {
                    let keys = [&keys[..], &[key]].concat();
                    changes.push(Change {
                        keys,
                        said,
                        about: &PLACE,
                    });
                }
            }
        }
        if at(root, &RECORD).is_some_and(|record| record.contains_key("release")) {
            changes.push(Change {
                keys: RECORD.to_vec(),
                said: &self.record,
                about: &NOTES,
            });
        }
        edit::changed(text, &changes).ok_or_else(|| {
            format!(
                "an update cannot change where {path} finds Bento's packages, or which release it \
                 records, without changing something else there. Write each package as \
                 `name = {{ … }}` on a line of its own, and the record as lines below \
                 [workspace.metadata.bento]. Commit that, then run this again"
            )
        })
    }

    /// `text` with the newer release in each address of the older's files.
    fn addresses(&self, text: &str) -> String {
        let [old, new] = &self.references;
        let mut text = text.to_owned();
        for kind in ["blob", "tree"] {
            let start = format!("{REPOSITORY}/{kind}/");
            let old = format!("{start}{old}");
            let mut out = String::with_capacity(text.len());
            let mut rest = text.as_str();
            while let Some(at) = rest.find(&old) {
                let (before, found) = rest.split_at(at);
                let after = &found[old.len()..];
                // Not the start of another name, such as `v0.5.0-rc.1`. A
                // full stop may end a sentence there.
                let mut next = after.chars();
                let goes_on = match next.next() {
                    Some('.') => next.next().is_some_and(char::is_alphanumeric),
                    Some(c) => c.is_alphanumeric() || "-_".contains(c),
                    None => false,
                };
                out.push_str(before);
                if goes_on {
                    out.push_str(&old);
                } else {
                    out.push_str(&start);
                    out.push_str(new);
                }
                rest = after;
            }
            out.push_str(rest);
            text = out;
        }
        text
    }
}

pub fn is_manifest(path: &str) -> bool {
    path == "Cargo.toml" || path.ends_with("/Cargo.toml")
}

/// The keys that lead to each table of the manifest `root` that names what its
/// crates need, if it has that table.
fn dependency_tables(root: &dyn TableLike) -> Vec<Vec<&str>> {
    let mut tables = vec![vec!["workspace", "dependencies"]];
    tables.extend(DEPENDENCIES.map(|kind| vec![kind]));
    for (target, _) in at(root, &["target"]).into_iter().flat_map(TableLike::iter) {
        tables.extend(DEPENDENCIES.map(|kind| vec!["target", target, kind]));
    }
    tables
}

/// Whether `entry`, a dependency on one of Bento's packages in the project's
/// `manifest`, takes it from Bento's repository, a registry or a checkout
/// beside the project: not from the workspace, which says it elsewhere, nor
/// from a copy in the project, nor from a repository of someone else's.
fn is_from_outside(manifest: &str, entry: &dyn TableLike) -> bool {
    let value = |key| entry.get(key).and_then(Item::as_str);
    if let Some(git) = value("git") {
        let git = git.trim_end_matches('/').trim_end_matches(".git");
        return git == REPOSITORY;
    }
    match value("path") {
        Some(path) => leads_out(manifest, Path::new(path)),
        None => value("version").is_some(),
    }
}

/// Whether `path`, from the folder of the project's `manifest`, leads out of
/// the project.
fn leads_out(manifest: &str, path: &Path) -> bool {
    let mut depth = manifest.matches('/').count();
    path.is_absolute()
        || path.components().any(|part| {
            match part {
                Component::ParentDir if depth == 0 => return true,
                Component::ParentDir => depth -= 1,
                Component::Normal(_) => depth += 1,
                _ => {}
            }
            false
        })
}

/// What a dependency says of where `package` is, for a project that takes Bento
/// from `source`.
fn place(source: &Source, package: &str, folder: &Path) -> Result<Said, String> {
    let text = format!("it = {}", source.dependency(package, folder));
    let document = Document::parse(text.as_str())
        .map_err(|err| format!("could not read how a project names {package}: {err}"))?;
    let entry = document.as_table().get("it").and_then(Item::as_table_like);
    let said = entry.into_iter().flat_map(TableLike::iter);
    Ok(said
        .filter(|(key, _)| *key != "package")
        .filter_map(|(key, value)| Some((key.to_owned(), text[value.span()?].to_owned())))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sample::Sample;

    const ROOT: &str = "Cargo.toml";

    fn tag(version: &str) -> Source {
        Source::Tag(format!("v{version}"))
    }

    fn rev(commit: &str) -> Source {
        Source::Rev(commit.to_owned())
    }

    fn crates_io(version: &str) -> Source {
        Source::CratesIo(version.to_owned())
    }

    /// The repository in `root`, and the same as if it were a later release,
    /// 99.0.0. Each is from what `from` and `to` make of its version.
    fn releases(root: &Path, [from, to]: [&dyn Fn(&str) -> Source; 2]) -> [Release; 2] {
        let read = || Release::at(root.to_path_buf(), tag("0.0.0")).expect("a release");
        let (mut older, mut newer) = (read(), read());
        older.source = from(&older.version);
        newer.version = "99.0.0".to_owned();
        newer.source = to(&newer.version);
        [older, newer]
    }

    fn answers(example: bool) -> Answers {
        Answers {
            name: "zephyr".to_owned(),
            example,
        }
    }

    /// A repository whose projects name what is Bento's in each way that
    /// there is.
    fn sample() -> Sample {
        // Packages of crates.io hold their manifests under other names.
        let packed = "[package]\nname = \"orders\"\n";
        Sample::new()
            .with("server/Cargo.toml.packed", "[[bin]]\nname = \"sample\"\n")
            .with("modules/orders/Cargo.toml.packed", packed)
            .with(
                "cargo-bento/template/Cargo.toml.tmpl",
                "[workspace]\nmembers = [\"modules/orders\"]\n\n\
                 [workspace.dependencies]\n\
                 kernel = {{package sample-kernel}}\n\n\
                 {{crate uuid}}\n\n\
                 [workspace.metadata.bento]\n\
                 release = \"{{version}}\"\n\
                 {{note}}\n\
                 answers = { name = \"{{name}}\", example = {{example}} }\n",
            )
            .with(
                "cargo-bento/template/README.md",
                "# {{name}}\n\nOn {{source}}, whose [files]({{address}}) say [why](docs/why.md).\n",
            )
    }

    /// What raises a project of the sample, which is of 1.2.3.
    fn sample_raise(from: &dyn Fn(&str) -> Source, to: &dyn Fn(&str) -> Source) -> Raise {
        let sample = sample();
        let [older, newer] = releases(&sample.root(), [from, to]);
        raise(&older, &newer)
    }

    fn raised(raise: &Raise, manifest: &str) -> String {
        let raised = raise.manifest(ROOT, manifest);
        raised.expect("a manifest that it can change")
    }

    fn raise(older: &Release, newer: &Release) -> Raise {
        let base = project::files(older, &answers(true)).expect("a project");
        Raise::new(older, newer, &answers(true), &base).expect("both name their packages")
    }

    /// Whatever a project starts with, only the release's own changes are left
    /// for the merge.
    #[test]
    fn nothing_but_the_name_is_different_after_it() {
        let sample = sample();
        only_the_name(&sample.root(), [&crates_io, &crates_io]);
        for root in [sample.root(), checks::workspace_root()] {
            only_the_name(&root, [&tag, &tag]);
            only_the_name(&root, [&|_| rev("0a1b2c3"), &tag]);
            only_the_name(&root, [&tag, &|_| rev("0a1b2c3")]);
            only_the_name(&root, [&|_| rev("0a1b2c3"), &|_| rev("4d5e6f7")]);
        }
    }

    fn only_the_name(root: &Path, sources: [&dyn Fn(&str) -> Source; 2]) {
        let [older, newer] = releases(root, sources);
        for answers in [true, false].map(answers) {
            let base = project::files(&older, &answers).expect("a project");
            let raise = Raise::new(&older, &newer, &answers, &base).expect("a raise");
            let renamed = project::files_named(&older, &answers, Named::of(&newer));
            let renamed = renamed.expect("the same project");
            let mut changed = 0;
            for (path, text) in &base {
                let raised = raise.text(path, text);
                assert_eq!(raised, renamed[path], "{path}, to {:?}", newer.source);
                // A second one finds nothing to do.
                assert_eq!(raise.text(path, &raised), raised, "{path}");
                changed += usize::from(raised != *text);
            }
            assert!(changed > 1, "{changed} files name a release");
        }
    }

    #[test]
    fn a_dependency_moves_whatever_the_project_made_of_it() {
        let raise = sample_raise(&tag, &tag);
        let git = format!("git = \"{REPOSITORY}\"");
        for (before, after) in [
            // As another tool left it, further on than the record says.
            (
                format!("kernel = {{ package = \"sample-kernel\", {git}, tag = \"v1.4.0\" }}"),
                format!("kernel = {{ package = \"sample-kernel\", {git}, tag = \"v99.0.0\" }}"),
            ),
            (
                format!(
                    "kernel = {{ {git}, package = \"sample-kernel\", rev = \"0a\", \
                     features = [\"a\"] }} # Why."
                ),
                format!(
                    "kernel = {{ {git}, package = \"sample-kernel\", tag = \"v99.0.0\", \
                     features = [\"a\"] }} # Why."
                ),
            ),
            (
                "sample-kernel = { path = \"../kernel\", optional = true }".to_owned(),
                format!("sample-kernel = {{ {git}, tag = \"v99.0.0\", optional = true }}"),
            ),
            (
                "sample-kernel = { version = \"1.2\", default-features = false }".to_owned(),
                format!("sample-kernel = {{ {git}, tag = \"v99.0.0\", default-features = false }}"),
            ),
            (
                "sample-kernel = \"1.2.3\"".to_owned(),
                format!("sample-kernel = {{ {git}, tag = \"v99.0.0\" }}"),
            ),
            // On a line of its own each, among another's.
            (
                format!("sample-kernel.{git}\naxum = \"0.8\"\nsample-kernel.rev = \"0a\""),
                format!("sample-kernel.{git}\naxum = \"0.8\"\nsample-kernel.tag = \"v99.0.0\""),
            ),
        ] {
            for table in [
                "workspace.dependencies",
                "dev-dependencies",
                "target.'cfg(unix)'.dependencies",
            ] {
                let manifest = |entry| format!("[{table}]\n{entry}\nuuid = \"1\"\n");
                assert_eq!(raised(&raise, &manifest(&before)), manifest(&after));
            }
        }
        let table = |place: &str| {
            format!("[dependencies.sample-kernel]\nfeatures = [\"a\"]\n{place}\noptional = true\n")
        };
        assert_eq!(
            raised(&raise, &table(&format!("{git}\ntag = \"v1.2.3\""))),
            table(&format!("{git}\ntag = \"v99.0.0\""))
        );
        // Once Bento is on crates.io.
        let manifest = |place| format!("[dependencies]\nsample-kernel = {place} # Why.\n");
        assert_eq!(
            raised(
                &sample_raise(&crates_io, &crates_io),
                &manifest("\"1.2.3\"")
            ),
            manifest("\"99.0.0\"")
        );
    }

    /// Written in a way that no edit fits, it is for the person to change, and
    /// never half changed.
    #[test]
    fn a_manifest_that_it_cannot_change_is_told_of() {
        let raise = sample_raise(&tag, &tag);
        let manifest = "dependencies = { sample-kernel.path = \"../../kernel\", uuid = \"1\" }\n";
        let why = raise.manifest("server/Cargo.toml", manifest);
        let why = why.expect_err("two keys for one, in another table's braces");
        assert!(why.contains("where server/Cargo.toml finds"), "{why}");
        assert_eq!(raise.text("server/Cargo.toml", manifest), manifest);
    }

    #[test]
    fn what_is_from_elsewhere_stays() {
        let raise = sample_raise(&tag, &tag);
        for manifest in [
            // The workspace says where it is, or the project has it.
            "[dependencies]\nsample-kernel.workspace = true\n",
            "[dependencies]\nsample-kernel = { path = \"vendor/kernel\" }\n",
            "[dependencies]\nsample-kernel = { git = \"https://example.com/it\", tag = \"v1.2.3\" }\n",
            "[dependencies]\nuuid = { version = \"1.2.3\" }\n",
            "[patch.crates-io]\nsample-kernel = { path = \"../kernel\" }\n",
            // Another's record, and no manifest at all.
            "[workspace.metadata.other]\nrelease = \"1.2.3\"\n",
            "[workspace.metadata.bento.inner-crates]\nuuid = \"IDs\"\n",
            "<<<<<<< ours\n",
        ] {
            assert_eq!(raised(&raise, manifest), manifest);
            // Also where it says the same as a line of the release's.
            assert_eq!(raise.text(ROOT, manifest), manifest);
        }
    }

    #[test]
    fn a_folder_of_the_project_is_no_checkout_beside_it() {
        let raise = sample_raise(&tag, &tag);
        let manifest =
            |path: &str| format!("[dependencies]\nsample-kernel = {{ path = \"{path}\" }}\n");
        for (at, path, moves) in [
            (
                "modules/a/domain/Cargo.toml",
                "../../../vendor/kernel",
                false,
            ),
            ("modules/a/domain/Cargo.toml", "../kernel", false),
            (
                "modules/a/domain/Cargo.toml",
                "../../../../bento/kernel",
                true,
            ),
            ("server/Cargo.toml", "../kernel", false),
            ("server/Cargo.toml", "x/../../../kernel", true),
            (ROOT, "./vendor/../kernel", false),
            (ROOT, "../kernel", true),
            (ROOT, "/work/bento/kernel", true),
        ] {
            let before = manifest(path);
            let after = raise.manifest(at, &before).expect("a manifest");
            assert_eq!(after != before, moves, "{path} in {at}");
        }
    }

    #[test]
    fn the_record_says_where_the_project_is() {
        let record = |note: &str| {
            format!(
                "[workspace.metadata.bento]\n# Ours.\nrelease = {note}\n\
                 answers = {{ name = \"zephyr\", example = true }}\n\n[profile.dev]\n"
            )
        };
        let source = |commit: Option<&'static str>| {
            move |version: &str| commit.map_or_else(|| tag(version), rev)
        };
        let note = |commit: Option<&str>| match commit {
            Some(commit) => format!("\nrev = \"{commit}\""),
            None => String::new(),
        };
        let commits = [None, Some("0a1b2c3"), Some("4d5e6f7")];
        for (from, to) in commits
            .into_iter()
            .flat_map(|from| commits.map(|to| (from, to)))
        {
            let raise = sample_raise(&source(from), &source(to));
            let before = record(&format!("\"1.2.3\" # Of May.{}", note(from)));
            let after = record(&format!("\"99.0.0\" # Of May.{}", note(to)));
            assert_eq!(raised(&raise, &before), after);
            // A second one finds nothing to do.
            assert_eq!(raised(&raise, &after), after);
        }
        // A project that was made from a checkout.
        let raise = sample_raise(&tag, &tag);
        let before = record("\"1.2.3\"\npath = \"/work/bento\"");
        assert_eq!(raised(&raise, &before), record("\"99.0.0\""));
        // In a table that the project wrote its own way.
        let manifest =
            |of: &str| format!("[workspace.metadata]\nbento = {{ {of}answers = {{}} }}\n");
        assert_eq!(
            raised(&raise, &manifest("release = \"1.2.3\", rev = \"0a\", ")),
            manifest("release = \"99.0.0\", ")
        );
    }

    #[test]
    fn a_sentence_that_the_project_wrote_itself_stays() {
        let raise = sample_raise(&tag, &tag);
        let address = |of: &str| format!("{REPOSITORY}/blob/{of}/docs/why.md");
        let text = |of: &str, address: &str| {
            format!(
                "# zephyr\n\nOn Bento {of}, whose [files]({REPOSITORY}/tree/{of}) say \
                 [why]({address}).\n\nWe moved to Bento v1.2.3 in March: {address}.\n"
            )
        };
        let before = text("v1.2.3", &address("v1.2.3"));
        let after = text("v99.0.0", &address("v99.0.0"));
        assert_eq!(raise.text("README.md", &before), after);
        // A file of the project's own, whose addresses are Bento's all the
        // same, and those of other releases.
        let own = |of: &str| {
            format!(
                "See {REPOSITORY}/tree/{of}. Not {}, {} nor Bento v1.2.3.\n",
                address("v1.2.3-rc.1"),
                address("v1.2.30"),
            )
        };
        assert_eq!(raise.text("docs/own.md", &own("v1.2.3")), own("v99.0.0"));
    }
}
