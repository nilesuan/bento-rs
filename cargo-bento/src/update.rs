//! `cargo bento update`: takes a project to a newer release of Bento, as far
//! as one deploy safely can.
//!
//! What a project started with goes on changing in Bento, such as its
//! workflows and its image. So this makes the project twice again, as the
//! release that it is on made it and as the newer one does, and brings what
//! differs into the project's own files ([`crate::merge`]). It wants nothing
//! uncommitted before it starts, and commits nothing, so git shows all that
//! it did, and takes it back.
//!
//! See [ADR 0204](../../docs/adr/0204-update-a-project-by-a-three-way-merge.md).

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use checks::upgrade::{Section, Version};

use crate::{
    codemods,
    git::uncommitted,
    lock,
    merge::{self, Fate, Files},
    package, project,
    raise::{Raise, is_manifest},
    record::{Project, Record},
    release::Release,
    report::{Outcome, Report},
    source::Source,
    target::{self, Deployed},
};

/// What `update` is asked for.
#[derive(Debug, PartialEq, Eq)]
pub struct Order {
    /// Where to go. Without it, as far as one deploy can.
    pub target: Option<Source>,
}

/// What came of an update.
#[derive(Debug)]
pub struct Done {
    /// What it did, and what is left to do.
    pub said: String,
    /// Whether nothing of it waits for a person.
    pub whole: bool,
}

impl Order {
    /// Reads the words after `update`.
    pub fn parse(words: &[&str]) -> Result<Self, String> {
        let mut target = None;
        let mut words = words.iter();
        while let Some(&word) = words.next() {
            let source: fn(String) -> Source = match word {
                "--tag" => Source::Tag,
                "--rev" => Source::Rev,
                // Left out of the help: nothing of Bento's is there yet.
                "--crates-io" => Source::CratesIo,
                _ => return Err(format!("`update` knows no {word}")),
            };
            let value = words.next().filter(|value| !value.starts_with('-'));
            let value = value.ok_or_else(|| format!("{word} takes a value"))?;
            if target.replace(source((*value).to_owned())).is_some() {
                return Err("say where to go once: --tag or --rev".to_owned());
            }
        }
        Ok(Self { target })
    }
}

/// Updates the project that `here` is in, as `order` asks, and says what came
/// of it. Where this fails, nothing in the project changed.
pub fn run(order: Order, here: &Path) -> Result<Done, String> {
    let Project { root, record } = Project::find(here)?;
    let name = &record.answers.name;
    refuse_uncommitted(&root)?;
    if let Source::Path(folder) = &record.source {
        return Err(format!(
            "{name} takes Bento from a checkout, {}, which has moved on since: nobody kept what \
             it was when the project's files came from it. In the root Cargo.toml, below \
             [workspace.metadata.bento], give `release` the release that the files are most \
             like, and take the line `path` away. Commit that, then run this again",
            folder.display()
        ));
    }

    let goal = Goal::find(order.target, &root, &record)?;
    let older = Release::find(record.source.clone(), &root)?;
    let newer = goal.release.as_ref().unwrap_or(&older);
    package::refuse_to_lose(&root, &newer.source)?;
    let mut base = project::files(&older, &record.answers)?;
    let raise = Raise::new(&older, newer, &record.answers, &base)?;
    let mut theirs = project::files(newer, &record.answers)?;
    // The packages that the project took over are files of its own too.
    let copies = package::copies(&root, &older, newer)?;
    for (files, copies) in [&mut base, &mut theirs].into_iter().zip(copies) {
        files.extend(copies);
    }
    // What a tool writes in the project is not merged as text.
    for path in older.recipe.later.iter().chain(&newer.recipe.later) {
        base.remove(path);
        theirs.remove(path);
    }

    // Something else may have moved the project's dependencies.
    let mut named = true;
    for (path, text) in manifests(&root)? {
        named &= raise.manifest(&path, &text)? == text;
    }
    if named && older.source == newer.source {
        return Ok(Done {
            said: goal.nothing_to_do(name, &older),
            whole: true,
        });
    }

    let mut notes: Vec<String> = goal.waits().into_iter().collect();
    notes.extend(goal.goes_back(&root));
    notes.extend(without_the_example(&root, &older, &record));
    let update = Update {
        root: &root,
        older: &older,
        newer,
        raise: &raise,
        rules: goal.rules(newer),
        base,
        theirs,
    };
    let mut outcome = Outcome::default();
    outcome.stopped = update.apply(&mut outcome).err();
    // Whatever failed, the person needs to know what the releases ask for.
    let guide = goal.passed.iter();
    let report = Report {
        root: &root,
        name,
        from: older.source.describe(),
        to: newer.source.describe(),
        notes,
        outcome,
        guide: guide.map(|it| newer.for_a_terminal(&it.text)).collect(),
        asks: goal.passed.iter().any(|section| !section.asks.is_empty()),
    };
    Ok(Done {
        said: report.text(),
        whole: report.outcome.is_whole(),
    })
}

/// Refuses a project whose changes no commit has: git could not tell them
/// from an update's, nor take back the one without the other.
fn refuse_uncommitted(root: &Path) -> Result<(), String> {
    const NAMED: usize = 10;
    let found = uncommitted(root).map_err(|why| {
        format!(
            "git cannot say whether every change in {} is committed, which is the way back from \
             an update: {why}",
            root.display()
        )
    })?;
    if found.is_empty() {
        return Ok(());
    }
    let mut named: Vec<String> = found.iter().take(NAMED).cloned().collect();
    if found.len() > NAMED {
        named.push(format!("and {} more", found.len() - NAMED));
    }
    Err(format!(
        "{} has changes that no commit has. Commit them, or put them away with \
         `git stash --include-untracked`, then run this again:\n  {}",
        root.display(),
        named.join("\n  ")
    ))
}

/// Each `Cargo.toml` of the project in `root`, with its text.
fn manifests(root: &Path) -> Result<Vec<(String, String)>, String> {
    let mut unreadable = Vec::new();
    let files = checks::links::files(root, &mut unreadable);
    if let Some(problem) = unreadable.into_iter().next() {
        return Err(problem);
    }
    let paths = files.into_iter().filter(|path| is_manifest(path));
    paths
        .filter_map(|path| match fs::read_to_string(root.join(&path)) {
            Ok(text) => Some(Ok((path, text))),
            // A link to nothing.
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => Some(Err(format!("could not read {path}: {err}"))),
        })
        .collect()
}

/// Where an update goes.
#[derive(Debug)]
struct Goal {
    /// None where the project is on it already.
    release: Option<Release>,
    version: Version,
    /// What the guide says of each release on the way, the oldest first.
    passed: Vec<Section>,
    /// What the guide says of the newest release, if that is a later one.
    newest: Option<Section>,
    deployed: Option<Deployed>,
}

impl Goal {
    /// `target`, if one deploy takes the project in `root` there, or the
    /// newest release that one does. `record` says where the project is.
    fn find(target: Option<Source>, root: &Path, record: &Record) -> Result<Self, String> {
        let deployed = target::deployed(root)?;
        match target {
            Some(source) => Self::asked_for(source, root, record, deployed),
            None => Self::furthest(root, record, deployed),
        }
    }

    fn asked_for(
        source: Source,
        root: &Path,
        record: &Record,
        deployed: Option<Deployed>,
    ) -> Result<Self, String> {
        let release = Release::find(source, root)?;
        let version = release.number()?;
        if let Some(why) = target::back(&release, version, record) {
            return Err(why);
        }
        let guide = release.guide()?;
        // A commit may hold what no release has yet.
        let unreleased = matches!(release.source, Source::Rev(_))
            .then(|| guide.sections.first().filter(|it| it.version.is_none()))
            .flatten();
        let section = unreleased.or_else(|| target::section(&guide, version));
        let section = section.ok_or_else(|| target::unknown(&release, version))?;
        let refused = target::refused(&guide, section, version, record.release, deployed.as_ref());
        if let Some(why) = refused {
            return Err(why);
        }
        let mut passed: Vec<Section> = guide
            .passed(record.release, version)
            .into_iter()
            .cloned()
            .collect();
        passed.extend(unreleased.cloned());
        Ok(Self {
            release: Some(release),
            version,
            passed,
            newest: None,
            deployed,
        })
    }

    fn furthest(root: &Path, record: &Record, deployed: Option<Deployed>) -> Result<Self, String> {
        // It stays a project of tags, or of packages of crates.io.
        let of = |version: Version| match record.source {
            Source::CratesIo(_) => Source::CratesIo(version.to_string()),
            _ => Source::release(version),
        };
        let stays = |newest, deployed| Self {
            release: None,
            version: record.release,
            passed: Vec::new(),
            newest,
            deployed,
        };
        let released = target::released(root)?;
        let newest = released.last().copied().unwrap_or(record.release);
        if newest <= record.release {
            return Ok(stays(None, deployed));
        }
        let release = Release::find(of(newest), root)?;
        let guide = release.guide()?;
        let of_newest = target::section(&guide, newest);
        let of_newest = of_newest.ok_or_else(|| target::unknown(&release, newest))?;
        // None, for a project whose deployed release is older than all that
        // the guide tells of, or where a branch is on its way already.
        let version = target::furthest(&guide, &released, deployed.as_ref())
            .filter(|version| *version > record.release);
        let Some(version) = version else {
            return Ok(stays(Some(of_newest.clone()), deployed));
        };
        let passed = guide.passed(record.release, version);
        let passed = passed.into_iter().cloned().collect();
        let later = (version < newest).then(|| of_newest.clone());
        let release = if version == newest {
            release
        } else {
            Release::find(of(version), root)?
        };
        if let Some(why) = target::back(&release, version, record) {
            return Err(why);
        }
        Ok(Self {
            release: Some(release),
            version,
            passed,
            newest: later,
            deployed,
        })
    }

    /// What the project called `name` is told, which is on `release`, where
    /// it should be.
    fn nothing_to_do(&self, name: &str, release: &Release) -> String {
        let on = format!("{name} is on {}", release.source.describe());
        match self.waits() {
            Some(waits) => format!("{on}.\n\n{waits}"),
            None if self.release.is_none() && matches!(release.source, Source::Rev(_)) => format!(
                "{on}, and no release is newer than {}, which that is of. `--rev <commit>` goes \
                 to a later commit",
                self.version
            ),
            None if self.release.is_some() => format!("{on} already"),
            None => format!("{on}, and is up to date"),
        }
    }

    /// What to say of a newer release than the one that this goes to.
    fn waits(&self) -> Option<String> {
        let section = self.newest.as_ref()?;
        let newest = section.version?;
        let deployed = self.deployed.as_ref()?;
        let (has, version) = (deployed.version, self.version);
        let first = if version > has {
            format!("Merge and deploy {version} first, then run this again.")
        } else {
            format!("No release that {has} can go to leads there.")
        };
        Some(format!(
            "Bento {newest} is out too, but one deploy takes a project there only from {from} or \
             later, and {told}. {first} Until then, `cargo deny` may name a flaw that a later \
             release fixes. If it holds up your work, `deny.toml` can pass over it for that long, \
             in `[advisories]`:\n\n  \
             ignore = [{{ id = \"RUSTSEC-…\", reason = \"fixed in Bento {newest}, which comes \
             once {version} is deployed\", expiry = \"<the day it comes by>\" }}]",
            from = section.from,
            told = deployed.told(),
        ))
    }

    /// What to say where the project's manifest asks for a later release than
    /// the one that this goes to.
    fn goes_back(&self, root: &Path) -> Option<String> {
        let manifest = fs::read_to_string(root.join("Cargo.toml")).ok()?;
        let asked = Record::asked_for(&manifest).filter(|asked| *asked > self.version)?;
        let version = self.version;
        // Without a newer one that waits, a person chose where to go.
        let further = self.newest.as_ref().and(self.deployed.as_ref());
        let further = further.map(|deployed| {
            let told = deployed.told();
            format!(", which is further than one deploy can go: {told}")
        });
        Some(format!(
            "Cargo.toml asked for Bento {asked} already{}. It asks for {version} now.",
            further.unwrap_or_default()
        ))
    }

    /// The rules that make edits which the releases on the way to `release`
    /// ask for, the oldest one's first.
    fn rules(&self, release: &Release) -> Vec<PathBuf> {
        let sections = self.passed.iter().map(|section| section.version);
        sections
            .flat_map(|version| {
                let name = version.map_or("unreleased".to_owned(), |it| it.to_string());
                release.codemods(&name)
            })
            .collect()
    }
}

/// What to say to a project that has lost the example, and does not say so in
/// its record: each file of the example that Bento changes is news to it, and
/// so is each line that names one.
fn without_the_example(root: &Path, release: &Release, record: &Record) -> Option<String> {
    // The files that describe the API come back with the tests.
    let recipe = &release.recipe;
    let example = recipe.example.iter();
    let mut example = example
        .filter(|path| !recipe.later.contains(path))
        .peekable();
    let gone = example.peek().is_some() && example.all(|path| !root.join(path).exists());
    (record.answers.example && gone).then(|| {
        "The example is gone from this project. Say so in the root Cargo.toml, with \
         `example = false` in the `answers` below [workspace.metadata.bento], and the next \
         update passes over it."
            .to_owned()
    })
}

/// An update whose way is known, and all of whose files are at hand.
struct Update<'a> {
    root: &'a Path,
    older: &'a Release,
    newer: &'a Release,
    raise: &'a Raise,
    rules: Vec<PathBuf>,
    /// The files that each of the two makes of the project.
    base: Files,
    theirs: Files,
}

impl Update<'_> {
    /// Changes the project's files, and notes in `outcome` what came of it. An
    /// error is what ends it early; all else that fails is noted.
    fn apply(self, outcome: &mut Outcome) -> Result<(), String> {
        let root = self.root;

        // Before the merge, whose marks would keep a rule from reading a file.
        let ran = codemods::run(root, &self.rules);
        outcome.rules = ran.waiting;
        if !ran.applied.is_empty() {
            outcome.edited = uncommitted(root)?;
        }
        let base = codemods::in_files(self.base, &ran.applied)?;

        let raise = |path: &str, text: &str| self.raise.text(path, text);
        let names = [self.older, self.newer].map(|release| release.source.describe());
        let names = [names[0].as_str(), names[1].as_str()];
        outcome.files = merge::merge(root, &base, &self.theirs, &raise, names)?;
        // The project's own crates may name one of Bento's packages too.
        for (path, text) in manifests(root)? {
            let raised = self.raise.manifest(&path, &text)?;
            if raised != text {
                fs::write(root.join(&path), raised)
                    .map_err(|err| format!("could not write {path}: {err}"))?;
                outcome.files.entry(path).or_insert(Fate::Raised);
            }
        }

        lock::follow(self.older, self.newer, root)?;
        let mut conflicts = merge::conflicts(&outcome.files).map(|(path, _)| path);
        let conflict = conflicts.next().is_some();
        if merge::conflicts(&outcome.files).any(|(path, _)| is_manifest(path)) {
            outcome.lockfile = Some("it cannot read a manifest in conflict".to_owned());
        } else if let Err(why) = lock::settle(cargo(root, &outcome.files)) {
            outcome.lockfile = Some(why);
        }

        // Written by a test of the project's, unless that has gone.
        if root.join("server/tests/api").is_dir() {
            if conflict || outcome.lockfile.is_some() {
                outcome.snapshots = Some("it cannot before the steps above".to_owned());
            } else {
                outcome.snapshots = describe_the_api(cargo(root, &outcome.files)).err();
            }
            let described = &self.newer.recipe.later;
            let changed = uncommitted(root)?.into_iter();
            outcome.described = changed
                .filter(|path| path != lock::LOCKFILE && described.contains(path))
                .collect();
        }
        Ok(())
    }
}

/// The file that says which Rust a project is compiled with.
const TOOLCHAIN: &str = "rust-toolchain.toml";

/// Cargo, to run in the project in `root` after `files` changed.
///
/// Rustup has whatever it starts, and so this, stay with the toolchain that it
/// chose for it. A release that moves the project to another one may need
/// that, so rustup is to choose again.
fn cargo(root: &Path, files: &BTreeMap<String, Fate>) -> Command {
    let changed = files.get(TOOLCHAIN).is_some_and(|fate| *fate != Fate::Kept);
    if !changed || env::var_os(CHOSEN).is_none() {
        return checks::cargo(root);
    }
    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(root)
        .env_remove(CHOSEN)
        .env_remove("CARGO");
    cargo
}

/// Where rustup says which toolchain it chose.
const CHOSEN: &str = "RUSTUP_TOOLCHAIN";

/// Has `cargo`, which is to run in a project, write the files that describe
/// its API again.
fn describe_the_api(mut cargo: Command) -> Result<(), String> {
    let written = cargo
        .env("UPDATE_SNAPSHOTS", "1")
        .args(["test", "--package", "server", "--test", "api", "--"])
        .args(["schema", "openapi", "built_ins"])
        // What it did is for whoever reads why it failed, and no part of what
        // this command says.
        .stdout(Stdio::from(io::stderr()))
        .status()
        .map_err(|err| format!("could not run cargo: {err}"))?;
    if written.success() {
        Ok(())
    } else {
        Err("it does not yet, or a test failed, as cargo says above".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use checks::upgrade::Guide;

    use super::*;
    use crate::{project::Answers, sample::Sample};

    #[test]
    fn reads_where_to_go() {
        let read = |words: &[&str]| Order::parse(words).map(|order| order.target);
        assert_eq!(read(&[]), Ok(None));
        let tag = Source::Tag("v0.6.0".to_owned());
        assert_eq!(read(&["--tag", "v0.6.0"]), Ok(Some(tag)));
        let rev = Source::Rev("0a1b".to_owned());
        assert_eq!(read(&["--rev", "0a1b"]), Ok(Some(rev)));
        let crates_io = Source::CratesIo("0.6.0".to_owned());
        assert_eq!(read(&["--crates-io", "0.6.0"]), Ok(Some(crates_io)));
        for (words, why) in [
            (&["0.6.0"][..], "`update` knows no 0.6.0"),
            (&["--path", "../bento"], "`update` knows no --path"),
            (&["--tag", "--rev"], "--tag takes a value"),
            (&["--tag", "v1", "--tag", "v2"], "say where to go once"),
        ] {
            let refused = read(words).expect_err(why);
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn names_only_the_first_of_many_changes() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let root = folder.path();
        crate::git::git(root, &["init", "--quiet"]).expect("git does it");
        assert_eq!(refuse_uncommitted(root), Ok(()));
        let with = |files: std::ops::Range<usize>| {
            for file in files {
                fs::write(root.join(format!("{file:02}.txt")), "").expect("write the file");
            }
            refuse_uncommitted(root).expect_err("a change")
        };
        let ten = with(0..10);
        assert!(ten.ends_with("\n  08.txt\n  09.txt"), "{ten}");
        assert_eq!(with(10..12), format!("{ten}\n  and 2 more"));
    }

    /// What a release took away is still git's until that is committed, and a
    /// link of the project's may have led there.
    #[test]
    fn a_manifest_that_is_gone_is_passed_over_and_one_that_is_no_text_is_not() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let root = folder.path();
        let (here, gone) = (root.join("Cargo.toml"), root.join("gone/Cargo.toml"));
        fs::create_dir(root.join("gone")).expect("make the folder");
        for path in [&here, &gone] {
            fs::write(path, "[workspace]\n").expect("write the file");
        }
        for words in [&["init", "--quiet"][..], &["add", "--all"]] {
            crate::git::git(root, words).expect("git does it");
        }
        fs::remove_file(gone).expect("remove the file");
        fs::create_dir(root.join("link")).expect("make the folder");
        std::os::unix::fs::symlink("../gone/Cargo.toml", root.join("link/Cargo.toml"))
            .expect("make a link");
        let found = manifests(root).expect("the manifests");
        assert_eq!(
            found,
            [("Cargo.toml".to_owned(), "[workspace]\n".to_owned())]
        );
        fs::write(here, [0xff]).expect("write the file");
        let refused = manifests(root).expect_err("no text");
        assert!(
            refused.starts_with("could not read Cargo.toml: "),
            "{refused}"
        );
    }

    /// A release on the way there may have been taken back.
    #[test]
    fn says_what_a_later_release_waits_for() {
        let guide = "## 1.2.0\n\nOne deploy takes a project here from 1.1.0 or later.\n\n\
                     Nothing to do.\n";
        let version = |text| Version::parse(text).expect("a version");
        let waits = |goes_to, deployed| {
            let goal = Goal {
                release: None,
                version: version(goes_to),
                passed: Vec::new(),
                newest: Guide::parse(guide).expect("a guide").sections.pop(),
                deployed: Some(Deployed {
                    version: version(deployed),
                    branch: "main".to_owned(),
                }),
            };
            goal.waits().expect("the newest is further")
        };
        for (goes_to, deployed, said) in [
            ("1.1.0", "1.0.0", "Merge and deploy 1.1.0 first"),
            ("1.0.0", "1.0.0", "No release that 1.0.0 can go to leads"),
        ] {
            let waits = waits(goes_to, deployed);
            assert!(waits.contains(said), "{waits}");
        }
    }

    #[test]
    fn a_project_without_the_example_is_to_say_so() {
        let sample = Sample::new();
        let mut release = sample.release().expect("a release");
        release
            .recipe
            .example
            .push("server/openapi.json".to_owned());
        release.recipe.later.push("server/openapi.json".to_owned());
        let project = tempfile::tempdir().expect("a temporary folder");
        fs::create_dir(project.path().join("server")).expect("make the folder");
        fs::write(project.path().join("server/openapi.json"), "{}").expect("write the file");
        let said = |example| {
            let record = Record {
                release: release.number().expect("a version"),
                source: release.source.clone(),
                answers: Answers {
                    name: "shop".to_owned(),
                    example,
                },
            };
            without_the_example(project.path(), &release, &record)
        };
        assert!(said(true).is_some_and(|said| said.contains("`example = false`")));
        assert_eq!(said(false), None);
        fs::create_dir_all(project.path().join("modules/orders")).expect("make the folder");
        assert_eq!(said(true), None);
    }

    #[test]
    fn a_release_that_moves_the_toolchain_has_rustup_choose_again() {
        let root = Path::new("/work/shop");
        let program = |files: &[(&str, Fate)]| {
            let files = files.iter().map(|(path, fate)| ((*path).to_owned(), *fate));
            cargo(root, &files.collect()).get_program().to_owned()
        };
        let own = checks::cargo(root).get_program().to_owned();
        assert_eq!(program(&[("Cargo.toml", Fate::Updated)]), own);
        assert_eq!(program(&[(TOOLCHAIN, Fate::Kept)]), own);
        // Where rustup runs this test, as it does here and in CI.
        if env::var_os(CHOSEN).is_some() {
            assert_eq!(program(&[(TOOLCHAIN, Fate::Updated)]), "cargo");
        }
    }
}
