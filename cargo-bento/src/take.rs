//! `cargo bento take <package>`: copies one of Bento's packages into the
//! project, which builds its program from the copy from then on, and can
//! change it.
//!
//! The copy is what the release has ([`crate::package`]), in the folder that
//! it has there, and the project's root manifest names it twice: as a member
//! of the workspace, so that its tests run with the project's, and as a patch
//! of where Bento comes from, so that each other package of Bento's uses it
//! too. What a later release changes in it, `cargo bento update` merges.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use toml_edit::{Document, Item, Table};

use crate::{
    git::uncommitted,
    lock::{self, LOCKFILE},
    manifest::at,
    merge::Files,
    package::{self, REGISTRY},
    record::{FRAMEWORK, Project, Record},
    release::Release,
    source::{Source, quoted},
};

const MANIFEST: &str = "Cargo.toml";

/// What a root manifest says above the packages that the project took over.
const WHY: &str = "\
# Bento's packages that this project changes. Each is a copy, in the folder
# that it has in Bento's repository, and stands for Bento's own wherever one is
# asked for. `cargo bento update` merges each new release into it.
";

/// Takes `package` over into the project that `here` is in, and says what to
/// do next.
pub fn run(package: &str, here: &Path) -> Result<String, String> {
    let Project { root, record } = Project::find(here)?;
    if let Source::Path(checkout) = &record.source {
        return Err(format!(
            "the project takes Bento from {}, as it is there. Change {package} there: the \
             project is built with the change, and needs no copy",
            checkout.display()
        ));
    }
    let from = package::place(&record.source);
    refuse_uncommitted(&root)?;
    if let Some(folder) = package::taken(&root)?.get(package) {
        return Err(format!(
            "the project has {package} already, in {folder}: change it there"
        ));
    }
    on_its_release(&root, &record)?;

    let release = Release::find(record.source, &root)?;
    let folder = package::folder(&release, package)?;
    if root.join(&folder).exists() {
        return Err(format!(
            "the project cannot take {package} over: a copy of it has to be in {folder}, which \
             is there already"
        ));
    }
    let files = package::files(&release, package, &folder, &root)?;

    let before = Before::of(&root, &folder);
    let done = write(&root, &files)
        .and_then(|()| name(&root, package, &folder, from))
        .and_then(|()| lock::join(&release, &root))
        .and_then(|()| in_use(&root, package));
    match done {
        Ok(()) => Ok(next(package, &folder, &release.source.describe(), &files)),
        Err(why) => Err(match before.back() {
            Ok(()) => why,
            Err(err) => format!("{why}\nWhat this wrote is still there, for git to undo: {err}"),
        }),
    }
}

/// Refuses a project with changes that no commit has: git could not tell them
/// from what this changes, nor undo this alone.
fn refuse_uncommitted(root: &Path) -> Result<(), String> {
    let changed = uncommitted(root)
        .map_err(|why| format!("git cannot say whether all of the project is committed: {why}"))?;
    if changed.is_empty() {
        return Ok(());
    }
    Err(
        "the project has changes that no commit has. Commit them, or put them away with `git \
         stash --include-untracked`, then run this again: git shows what it did, and can undo it"
            .to_owned(),
    )
}

/// Refuses a project that Cargo gives another Bento than the one that its
/// record names, such as after `cargo update`: what an update merges into a
/// copy starts from the record's.
fn on_its_release(root: &Path, record: &Record) -> Result<(), String> {
    // A project may have none yet, or commit none.
    let Ok(lockfile) = lock::read(root) else {
        return Ok(());
    };
    let release = record.release.to_string();
    let named = match &record.source {
        Source::Tag(tag) => format!("?tag={tag}#"),
        Source::Rev(commit) => format!("?rev={commit}#"),
        Source::Path(_) | Source::CratesIo(_) => String::new(),
    };
    let (_, locked) = lock::packages(&lockfile);
    let other = locked.into_iter().find(|package| {
        let git = package.source.filter(|source| source.starts_with("git+"));
        package.name == FRAMEWORK
            && (package.version != release || git.is_some_and(|git| !git.contains(&named)))
    });
    match other {
        None => Ok(()),
        Some(other) => Err(format!(
            "the project's files are from {}, and it uses Bento {}{}. Bring the two together \
             first, with `cargo bento update`",
            record.source.describe(),
            other.version,
            other
                .source
                .map_or(String::new(), |from| format!(" ({from})")),
        )),
    }
}

/// What a project had before a package of Bento's came in.
struct Before {
    /// The first folder on the way to the copy that was not there.
    new: Option<PathBuf>,
    /// The files that this changes, and what each held, if it was there.
    files: [(PathBuf, Option<Vec<u8>>); 2],
}

impl Before {
    fn of(root: &Path, folder: &str) -> Self {
        // From the root down: `back` removes this one with all that is in it,
        // so it must never be the project itself, nor lie outside of it.
        let mut way = root.to_path_buf();
        let new = Path::new(folder).iter().find_map(|part| {
            way.push(part);
            (!way.exists()).then(|| way.clone())
        });
        let files = [MANIFEST, LOCKFILE].map(|file| {
            let path = root.join(file);
            let held = fs::read(&path).ok();
            (path, held)
        });
        Self { new, files }
    }

    /// Makes the project what it was.
    fn back(&self) -> io::Result<()> {
        if let Some(new) = self.new.as_ref().filter(|new| new.exists()) {
            fs::remove_dir_all(new)?;
        }
        for (path, held) in &self.files {
            match held {
                Some(held) => fs::write(path, held)?,
                None if path.exists() => fs::remove_file(path)?,
                None => {}
            }
        }
        Ok(())
    }
}

/// Writes `files`, by their paths from `root`.
fn write(root: &Path, files: &Files) -> Result<(), String> {
    for (path, text) in files {
        let path = root.join(path);
        path.parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&path, text))
            .map_err(|err| format!("could not write {}: {err}", path.display()))?;
    }
    Ok(())
}

/// Has the root manifest name the copy of `package` in `folder`, in place of
/// the one that is `from` elsewhere.
fn name(root: &Path, package: &str, folder: &str, from: &str) -> Result<(), String> {
    let path = root.join(MANIFEST);
    let text = fs::read_to_string(&path)
        .map_err(|err| format!("could not read {}: {err}", path.display()))?;
    let named = with_member(&text, folder)
        .and_then(|text| with_patch(&text, package, folder, from))
        .map_err(|why| format!("could not name {folder} in {}: {why}", path.display()))?;
    fs::write(&path, named).map_err(|err| format!("could not write {}: {err}", path.display()))
}

/// Refuses a lockfile that has another `package` than the copy. The patch
/// stands for where the record says that Bento comes from, and a project may
/// take a part of it from elsewhere, such as someone's own repository.
fn in_use(root: &Path, package: &str) -> Result<(), String> {
    let lockfile = lock::read(root)
        .map_err(|err| format!("could not read {}: {err}", root.join(LOCKFILE).display()))?;
    let (_, locked) = lock::packages(&lockfile);
    let mut others = locked
        .into_iter()
        .filter(|it| it.name == package)
        .filter_map(|it| it.source);
    match others.next() {
        None => Ok(()),
        Some(source) => Err(format!(
            "the project would use a second {package} beside the copy, from {source}: take all \
             of Bento from one place first"
        )),
    }
}

/// `text`, a root manifest, with `folder` as the last member of its workspace,
/// in the form that the list has.
fn with_member(text: &str, folder: &str) -> Result<String, String> {
    let manifest = Document::parse(text).map_err(|err| err.to_string())?;
    let members = at(manifest.as_table(), &["workspace"])
        .and_then(|workspace| workspace.get("members")?.as_array());
    let members = members.ok_or("its [workspace] has no list of members")?;
    if members.iter().any(|member| member.as_str() == Some(folder)) {
        return Ok(text.to_owned());
    }
    let nowhere = "cannot tell where its list of members is";
    let list = members.span().ok_or(nowhere)?;
    let new = quoted(folder);
    let Some(last) = members.iter().last() else {
        return Ok(with(text, list.start + 1, &new));
    };
    let last = last.span().ok_or(nowhere)?;
    let line = text[..last.start].rfind('\n').map_or(0, |end| end + 1);
    let indent = &text[line..last.start];
    let end = text[last.end..]
        .find('\n')
        .map_or(text.len(), |more| last.end + more);
    // A member a line, or all of them on one.
    if !indent.trim().is_empty() || line <= list.start || end >= list.end {
        return Ok(with(text, last.end, &format!(", {new}")));
    }
    let text = with(text, end, &format!("\n{indent}{new},"));
    let rest = text[last.end..].trim_start();
    Ok(if rest.starts_with(',') {
        text
    } else {
        with(&text, last.end, ",")
    })
}

/// `text`, a root manifest, which puts the copy of `package` in `folder` in
/// the place of the one that is `from` elsewhere.
fn with_patch(text: &str, package: &str, folder: &str, from: &str) -> Result<String, String> {
    let manifest = Document::parse(text).map_err(|err| err.to_string())?;
    let entry = format!("{package} = {{ path = {} }}\n", quoted(folder));
    let patches = at(manifest.as_table(), &["patch"]).and_then(|patch| patch.get(from));
    let table = match patches {
        None => None,
        Some(Item::Table(table)) => Some(table).filter(|table| !table.is_implicit()),
        Some(_) => {
            return Err(format!(
                "its patches of {from} are not in a table of their own"
            ));
        }
    };
    let Some(table) = table else {
        let key = if from == REGISTRY {
            from.to_owned()
        } else {
            quoted(from)
        };
        let text = text.trim_end();
        return Ok(format!("{text}\n\n{WHY}[patch.{key}]\n{entry}"));
    };
    // Below the last one that is there, or else the header.
    let below = last_of(table).ok_or("cannot tell where its patches are")?;
    Ok(match text[below..].find('\n') {
        Some(more) => with(text, below + more + 1, &entry),
        None => format!("{text}\n{entry}"),
    })
}

/// Where the last entry of `table` ends that is on lines of the table's own,
/// or its header if it has none.
fn last_of(table: &Table) -> Option<usize> {
    let entries = table.iter().filter(|(_, entry)| entry.is_value());
    let ends = entries.filter_map(|(_, entry)| Some(entry.span()?.end));
    ends.max().or_else(|| Some(table.span()?.start))
}

/// `text` with `new` at the place `at`.
fn with(text: &str, at: usize, new: &str) -> String {
    let (before, after) = text.split_at(at);
    format!("{before}{new}{after}")
}

/// What to do with a package that is taken over, whose files are `files`.
fn next(package: &str, folder: &str, release: &str, files: &Files) -> String {
    let services = services(files);
    let services = if services.is_empty() {
        String::new()
    } else {
        format!(
            " Some that it ignores need {}: `docker compose up` starts all of it here, and \
             .github/workflows/ci.yml has to start it too, beside Postgres.",
            services.into_iter().collect::<Vec<_>>().join(" and ")
        )
    };
    format!(
        "{package} is the project's own now, as {release} has it. It is in {folder}, and the rest \
         of Bento uses it from there. Commit it before you change it, so that git shows later \
         what is yours in it:\n\n  \
         git add --all && git commit --message \"chore: take over {package}\"\n\n\
         Then change it. Its tests run with the project's: `cargo test --workspace`.{services}\n\n\
         `cargo bento update` merges each later release into it, and what you and Bento both \
         changed is yours to settle, so change as little as you can. If a setting or a hook of \
         `framework` does the same, use that: it needs no merging."
    )
}

/// What the tests in `files` need to run, as those say that are ignored until
/// it is there. All but Postgres, which the CI of each project starts.
fn services(files: &Files) -> BTreeSet<&str> {
    let reasons = files
        .values()
        .flat_map(|text| text.split("#[ignore = \"needs ").skip(1));
    let services = reasons.filter_map(|rest| rest.split([';', '(', '"']).next());
    services
        .map(str::trim)
        .filter(|service| *service != "DATABASE_URL")
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::REPOSITORY;

    #[test]
    fn a_member_joins_the_list_in_the_form_that_the_list_has() {
        for (before, after) in [
            ("members = []", r#"members = ["new/one"]"#),
            (r#"members = ["a"]"#, r#"members = ["a", "new/one"]"#),
            (
                r#"members = [ "a", "b", ] # all"#,
                r#"members = [ "a", "b", "new/one", ] # all"#,
            ),
            (
                "members = [\n    \"a\", # why\n    # The end.\n]",
                "members = [\n    \"a\", # why\n    \"new/one\",\n    # The end.\n]",
            ),
            (
                "members = [\n  \"a\"\n]",
                "members = [\n  \"a\",\n  \"new/one\",\n]",
            ),
            (
                "members = [\n  \"a\", \"b\"\n]",
                "members = [\n  \"a\", \"b\", \"new/one\"\n]",
            ),
            (
                "members = [\n  \"a\"]",
                "members = [\n  \"a\", \"new/one\"]",
            ),
            (
                "members = [\"a\",\n  \"b\"]",
                "members = [\"a\",\n  \"b\", \"new/one\"]",
            ),
            // It may be there, from an earlier try.
            (
                r#"members = ["new/one", "a"]"#,
                r#"members = ["new/one", "a"]"#,
            ),
        ] {
            let root = |members| format!("# Mine.\n[workspace]\n{members}\nresolver = \"3\"\n");
            assert_eq!(
                with_member(&root(before), "new/one"),
                Ok(root(after)),
                "{before}"
            );
        }
        assert_eq!(
            with_member("[package]\nname = \"alone\"\n", "new/one"),
            Err("its [workspace] has no list of members".to_owned())
        );
    }

    #[test]
    fn says_which_services_the_tests_of_a_copy_need() {
        let test =
            |why: &str| format!("#[test]\n#[ignore = \"needs {why}; run it so\"]\nfn it() {{}}\n");
        let told = |texts: &[String]| {
            let files = texts.iter().enumerate();
            let files = files.map(|(nth, text)| (nth.to_string(), text.clone()));
            next("bento-new", "new/one", "Bento v1.2.3", &files.collect())
        };
        let none = told(&[test("DATABASE_URL"), "fn main() {}\n".to_owned()]);
        assert!(none.contains("`cargo test --workspace`.\n"), "{none}");
        let cache = test("Valkey on localhost:6379 (docker compose up -d)");
        let two = told(&[test("S3Mock on localhost:9090") + &cache, cache]);
        assert!(
            two.contains(
                "`cargo test --workspace`. Some that it ignores need S3Mock on localhost:9090 and \
                 Valkey on localhost:6379: "
            ),
            "{two}"
        );
    }

    #[test]
    fn a_failure_leaves_the_project_as_it_was() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let root = folder.path();
        let files = |list: &[&str]| {
            let texts = list.iter().map(|path| (path.to_string(), path.to_string()));
            texts.collect::<Files>()
        };
        write(root, &files(&["shared/own/lib.rs"])).expect("a project");
        fs::write(root.join(MANIFEST), "Mine.").expect("write the manifest");

        let before = Before::of(root, "shared/new/one");
        write(root, &files(&["shared/new/one/lib.rs", MANIFEST, LOCKFILE])).expect("a copy");
        // Again, in case it did not get to the end.
        for _ in 0..2 {
            before.back().expect("the project as it was");
            let text = fs::read_to_string(root.join(MANIFEST)).expect("the manifest");
            assert_eq!(text, "Mine.");
            assert!(root.join("shared/own/lib.rs").exists());
            for gone in ["shared/new", LOCKFILE] {
                assert!(!root.join(gone).exists(), "{gone}");
            }
        }
    }

    #[test]
    fn a_patch_joins_those_of_the_same_source() {
        let new = "bento-new = { path = \"new/one\" }\n";
        let patched = |text: &str, from| with_patch(text, "bento-new", "new/one", from);

        // The first of them, at the end of the file.
        let bare = "[workspace]\nmembers = []\n";
        assert_eq!(
            patched(bare, REPOSITORY),
            Ok(format!("{bare}\n{WHY}[patch.\"{REPOSITORY}\"]\n{new}"))
        );
        assert_eq!(
            patched(bare, REGISTRY),
            Ok(format!("{bare}\n{WHY}[patch.crates-io]\n{new}"))
        );
        // Another source's are not those.
        let other = format!("{bare}\n[patch.crates-io]\nserde = {{ path = \"serde\" }}\n");
        assert_eq!(
            patched(&other, REPOSITORY),
            Ok(format!("{other}\n{WHY}[patch.\"{REPOSITORY}\"]\n{new}"))
        );

        // Below the last one, whatever follows.
        let header = format!("{bare}\n# Why.\n[patch.\"{REPOSITORY}\"]\n");
        let one = "bento-one = { path = \"one\" } # mine\n";
        for (above, below) in [
            (header.clone(), ""),
            (header.clone(), "\n[profile.dev]\ndebug = 1\n"),
            (format!("{header}{one}"), ""),
            (
                format!("{header}{one}"),
                "\n# Last.\n[profile.dev]\ndebug = 1\n",
            ),
        ] {
            assert_eq!(
                patched(&format!("{above}{below}"), REPOSITORY),
                Ok(format!("{above}{new}{below}"))
            );
        }
        // A file that ends without the end of a line.
        assert_eq!(
            patched(format!("{header}{one}").trim_end(), REPOSITORY),
            Ok(format!("{header}{one}{new}"))
        );
        // A table for each, which leaves them no table of their own.
        let each = format!("{bare}\n[patch.\"{REPOSITORY}\".bento-one]\npath = \"one\"\n");
        let both = patched(&each, REPOSITORY).expect("a manifest");
        let both = Document::parse(both).expect("a manifest");
        let both = at(both.as_table(), &["patch", REPOSITORY]).expect("the patches");
        assert_eq!(both.len(), 2);

        let inline = format!("[patch]\n\"{REPOSITORY}\" = {{ }}\n");
        assert!(patched(&inline, REPOSITORY).is_err());
    }
}
