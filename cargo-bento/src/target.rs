//! Which release an update takes a project to: no further than one deploy
//! safely can, since a migration may take away only what the release that
//! still serves does not read, and never back.
//!
//! Each release's guide says from which release one deploy takes a project
//! there, for itself and for each release before it
//! ([`checks::upgrade`]).

use std::{collections::BTreeSet, path::Path};

use checks::upgrade::{Guide, Section, Version};
use toml_edit::{Document, Item};

use crate::{
    git::git,
    record::{FRAMEWORK, Record},
    release::Release,
    source::{REPOSITORY, Source},
};

/// The branches that releases of a project are deployed from, the first of
/// them that there is: the one that `cargo xtask migrations` compares with,
/// the same where there is no remote, what the remote calls its default, and
/// for want of one, the one at hand.
const BRANCHES: [&str; 4] = ["origin/main", "main", "origin/HEAD", "HEAD"];

/// The release of Bento that a project's deployed release has, as far as git
/// can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployed {
    pub version: Version,
    /// The branch that has it.
    pub branch: String,
}

impl Deployed {
    /// Where it is, for a person.
    pub fn told(&self) -> String {
        format!("{} has Bento {}", self.branch, self.version)
    }
}

/// What the project in `root` had of Bento where its branch left the one that
/// it is deployed from. None if there was no Bento: nothing is deployed that a
/// migration could break.
pub fn deployed(root: &Path) -> Result<Option<Deployed>, String> {
    let Some(branch) = BRANCHES.into_iter().find(|branch| {
        let commit = format!("{branch}^{{commit}}");
        git(root, &["rev-parse", "--verify", "--quiet", &commit]).is_ok()
    }) else {
        return Ok(None);
    };
    let fork = match git(root, &["merge-base", branch, "HEAD"]) {
        Ok(fork) => fork,
        Err(_) if git(root, &["rev-parse", "--is-shallow-repository"])?.trim() == "true" => {
            return Err(format!(
                "this clone of the project has only some of its last commits, and none from \
                 before the branch at hand left {branch}. So nothing tells which Bento is \
                 deployed. Fetch the others, then run this again:\n  git fetch --unshallow"
            ));
        }
        // Two histories may have no commit in common.
        Err(_) => branch.to_owned(),
    };
    let show = |file: &str| git(root, &["show", &format!("{}:./{file}", fork.trim())]).ok();
    let version = show("Cargo.lock")
        .and_then(|lock| locked(&lock))
        // A project need not commit its lockfile.
        .or_else(|| Record::release_of(&show("Cargo.toml")?));
    let name = git(root, &["rev-parse", "--abbrev-ref", branch])?;
    Ok(version.map(|version| Deployed {
        version,
        branch: name.trim().to_owned(),
    }))
}

/// The version of Bento that the lockfile `text` holds: the oldest, if it
/// holds more than one.
pub fn locked(text: &str) -> Option<Version> {
    let lock = Document::parse(text).ok()?;
    let packages = lock.as_table().get("package")?.as_array_of_tables()?;
    packages
        .iter()
        .filter(|package| package.get("name").and_then(Item::as_str) == Some(FRAMEWORK))
        .filter_map(|package| Version::parse(package.get("version")?.as_str()?))
        .min()
}

/// The releases of Bento: the tags of its repository.
pub fn released(near: &Path) -> Result<BTreeSet<Version>, String> {
    let listed = git(near, &["ls-remote", "--tags", "--refs", REPOSITORY])
        .map_err(|why| format!("git could not list the releases of {REPOSITORY}: {why}"))?;
    let versions: BTreeSet<Version> = listed
        .lines()
        .filter_map(|line| Version::parse(line.split_once("refs/tags/v")?.1))
        .collect();
    if versions.is_empty() {
        return Err(format!("{REPOSITORY} has no release yet"));
    }
    Ok(versions)
}

/// What `guide` says of the release `version`, if anything.
pub fn section(guide: &Guide, version: Version) -> Option<&Section> {
    let mut releases = guide.releases();
    releases
        .find(|(it, _)| *it == version)
        .map(|(_, section)| section)
}

/// What is wrong with a release whose own guide has no section for it.
pub fn unknown(release: &Release, version: Version) -> String {
    format!(
        "the upgrade guide of {} says nothing of {version}, and so not from which release one \
         deploy takes a project there",
        release.source.describe()
    )
}

/// The newest of `released` that one deploy takes a project to from
/// `deployed`, or from nothing, by `guide`, the newest release's.
pub fn furthest(
    guide: &Guide,
    released: &BTreeSet<Version>,
    deployed: Option<&Deployed>,
) -> Option<Version> {
    guide
        .releases()
        .filter(|(version, _)| released.contains(version))
        .find(|(_, section)| reaches(section, deployed))
        .map(|(version, _)| version)
}

fn reaches(section: &Section, deployed: Option<&Deployed>) -> bool {
    deployed.is_none_or(|deployed| section.from <= deployed.version)
}

/// Why the project of `record` may not go to `release`, of the version `to`, if
/// that is older than the Bento that the project is on, or was made without it.
pub fn back(release: &Release, to: Version, record: &Record) -> Option<String> {
    let is_older = to < record.release;
    let lacks = match &record.source {
        // A commit has the version of the last release before it.
        Source::Rev(commit) => release.has(commit).map_or(
            to == record.release && !matches!(release.source, Source::Rev(_)),
            |has| !has,
        ),
        _ => false,
    };
    (is_older || lacks).then(|| {
        format!(
            "the project is on {on} already, and {release} {how}. A database that the first has \
             migrated stops a server on the second. If nothing is deployed with it yet, take back \
             the commit that updated the project",
            on = record.source.describe(),
            release = release.source.describe(),
            how = if is_older {
                "is older"
            } else {
                "was made without that"
            },
        )
    })
}

/// Why a project may not go to `to`, of which `guide` is its own, from the
/// release `recorded`, if anything. `section` is what the guide says of it.
pub fn refused(
    guide: &Guide,
    section: &Section,
    to: Version,
    recorded: Version,
    deployed: Option<&Deployed>,
) -> Option<String> {
    let deployed = deployed?;
    if to < deployed.version {
        return Some(format!("{}, and {to} is older", deployed.told()));
    }
    if reaches(section, Some(deployed)) {
        return None;
    }
    let first = guide
        .furthest(deployed.version)
        .filter(|first| *first > recorded && *first < to);
    let first = match first {
        Some(first) => format!(
            "Take {first} first, which `cargo bento update` goes to by itself. Deploy it, then run \
             this again"
        ),
        None => format!("Deploy {recorded} first, then run this again"),
    };
    Some(format!(
        "one deploy takes a project to Bento {to} only from {from} or later, and {told}: its \
         migrations may take away what {deployed} still reads while it serves. {first}",
        from = section.from,
        told = deployed.told(),
        deployed = deployed.version,
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{project::Answers, sample::Sample};

    fn version(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    fn on(text: &str) -> Option<Deployed> {
        Some(Deployed {
            version: version(text),
            branch: "main".to_owned(),
        })
    }

    /// Each release, with the oldest that one deploy takes a project there
    /// from.
    const RELEASES: [(&str, &str); 4] = [
        ("0.7.0", "0.6.0"),
        ("0.6.1", "0.5.0"),
        ("0.6.0", "0.5.0"),
        ("0.5.0", "0.4.0"),
    ];

    fn guide() -> Guide {
        let sections = RELEASES.map(|(version, from)| {
            format!(
                "## {version}\n\nOne deploy takes a project here from {from} or later.\n\n\
                 Nothing to do.\n"
            )
        });
        Guide::parse(&sections.join("\n")).expect("a guide")
    }

    #[test]
    fn goes_as_far_as_one_deploy_can() {
        let guide = guide();
        let every: BTreeSet<_> = RELEASES.iter().map(|(it, _)| version(it)).collect();
        let to = |deployed: Option<Deployed>| {
            furthest(&guide, &every, deployed.as_ref()).map(|it| it.to_string())
        };
        assert_eq!(to(on("0.5.0")).as_deref(), Some("0.6.1"));
        assert_eq!(to(on("0.6.0")).as_deref(), Some("0.7.0"));
        assert_eq!(to(on("0.7.0")).as_deref(), Some("0.7.0"));
        // Nothing is deployed that a migration could break.
        assert_eq!(to(None).as_deref(), Some("0.7.0"));
        assert_eq!(to(on("0.3.0")), None);

        // A release that was taken back has no tag.
        let mut fewer = every.clone();
        fewer.remove(&version("0.6.1"));
        let to = furthest(&guide, &fewer, on("0.5.0").as_ref());
        assert_eq!(to, Some(version("0.6.0")));
    }

    #[test]
    fn refuses_to_go_back_and_to_skip_a_deploy() {
        let guide = guide();
        let refused = |to: &str, recorded: &str, deployed: Option<Deployed>| {
            let to = version(to);
            let section = section(&guide, to).expect("a release");
            refused(&guide, section, to, version(recorded), deployed.as_ref())
        };
        assert_eq!(refused("0.6.1", "0.5.0", on("0.5.0")), None);
        assert_eq!(refused("0.7.0", "0.5.0", None), None);
        assert_eq!(refused("0.7.0", "0.6.1", on("0.6.1")), None);
        // Another branch has brought it there already.
        assert_eq!(refused("0.6.1", "0.5.0", on("0.6.1")), None);
        for (to, recorded, deployed, why) in [
            (
                "0.6.0",
                "0.5.0",
                on("0.6.1"),
                "main has Bento 0.6.1, and 0.6.0 is older",
            ),
            (
                "0.7.0",
                "0.5.0",
                on("0.5.0"),
                "main has Bento 0.5.0: its migrations",
            ),
            ("0.7.0", "0.5.0", on("0.5.0"), "Take 0.6.1 first"),
            // It is on the way already, and has yet to be deployed.
            ("0.7.0", "0.6.1", on("0.5.0"), "Deploy 0.6.1 first"),
        ] {
            let said = refused(to, recorded, deployed).expect(why);
            assert!(said.contains(why), "{said}");
        }
    }

    /// A lockfile with the release `version`.
    fn lock(version: &str) -> String {
        format!("version = 4\n\n[[package]]\nname = \"{FRAMEWORK}\"\nversion = \"{version}\"\n")
    }

    #[test]
    fn what_is_deployed_is_what_the_branch_had_that_releases_come_from() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let (there, here) = (folder.path().join("there"), folder.path().join("here"));
        fs::create_dir(&there).expect("make the folder");
        let run = |root: &Path, words: &[&str]| {
            let who = ["-c", "user.name=A", "-c", "user.email=a@example.com"];
            git(root, &[&who[..], words].concat()).expect("git does it")
        };
        // The project may be a folder of the repository.
        let commit = |root: &Path, version: &str| {
            fs::create_dir_all(root.join("api")).expect("make the folder");
            fs::write(root.join("api/Cargo.lock"), lock(version)).expect("write the lockfile");
            run(root, &["add", "--all"]);
            run(root, &["commit", "--quiet", "--message", version]);
        };
        let is = |version: &str, branch: &str| {
            let deployed = deployed(&here.join("api")).expect("git answers");
            assert_eq!(
                deployed.map(|it| (it.version.to_string(), it.branch)),
                Some((version.to_owned(), branch.to_owned()))
            );
        };

        run(&there, &["init", "--quiet", "--initial-branch=trunk"]);
        assert_eq!(deployed(&there), Ok(None));
        commit(&there, "0.5.0");
        let from = there.to_str().expect("a path in UTF-8");
        run(folder.path(), &["clone", "--quiet", from, "here"]);
        is("0.5.0", "origin/trunk");
        // Another release on a branch of its own, or on the default one, is
        // not deployed yet; nor is one that came there since.
        run(&here, &["switch", "--quiet", "--create", "upgrade"]);
        commit(&here, "0.6.0");
        is("0.5.0", "origin/trunk");
        commit(&there, "0.7.0");
        run(&here, &["fetch", "--quiet"]);
        is("0.5.0", "origin/trunk");

        // Without a remote.
        run(&here, &["remote", "remove", "origin"]);
        is("0.6.0", "upgrade");
        run(&here, &["branch", "main", "HEAD~1"]);
        is("0.5.0", "main");
        run(&here, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        is("0.6.0", "origin/main");
    }

    /// A project may keep its lockfile to itself, but its manifest it cannot.
    #[test]
    fn without_a_lockfile_the_record_says_what_is_deployed() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let run = |words: &[&str]| {
            let who = ["-c", "user.name=A", "-c", "user.email=a@example.com"];
            git(folder.path(), &[&who[..], words].concat()).expect("git does it")
        };
        let manifest = "[workspace.metadata.bento]\nrelease = \"0.6.0\"\n";
        fs::write(folder.path().join("Cargo.toml"), manifest).expect("write the manifest");
        run(&["init", "--quiet", "--initial-branch=main"]);
        run(&["add", "--all"]);
        run(&["commit", "--quiet", "--message", "A project"]);
        assert_eq!(deployed(folder.path()), Ok(on("0.6.0")));

        // Nor does a branch need a commit in common with the one deployed.
        run(&["switch", "--quiet", "--orphan", "another"]);
        run(&["commit", "--quiet", "--allow-empty", "--message", "Anew"]);
        assert_eq!(deployed(folder.path()), Ok(on("0.6.0")));
    }

    /// Of one that has only the last commit of each branch, the tip of `main`
    /// may be further than what the branch at hand left.
    #[test]
    fn a_clone_without_its_history_is_asked_for_that() {
        let folder = tempfile::tempdir().expect("a temporary folder");
        let (there, here) = (folder.path().join("there"), folder.path().join("here"));
        fs::create_dir(&there).expect("make the folder");
        let run = |root: &Path, words: &[&str]| {
            let who = ["-c", "user.name=A", "-c", "user.email=a@example.com"];
            git(root, &[&who[..], words].concat()).expect("git does it")
        };
        let commit = |version: &str| {
            fs::write(there.join("Cargo.lock"), lock(version)).expect("write the lockfile");
            run(&there, &["add", "--all"]);
            run(&there, &["commit", "--quiet", "--message", version]);
        };
        run(&there, &["init", "--quiet", "--initial-branch=main"]);
        commit("0.5.0");
        run(&there, &["switch", "--quiet", "--create", "upgrade"]);
        commit("0.6.0");
        run(&there, &["switch", "--quiet", "main"]);
        commit("0.7.0");

        let from = format!("file://{}", there.display());
        run(
            folder.path(),
            &[
                "clone",
                "--quiet",
                "--depth=1",
                "--no-single-branch",
                &from,
                "here",
            ],
        );
        run(&here, &["switch", "--quiet", "upgrade"]);
        let refused = deployed(&here).expect_err("no commit in common");
        assert!(refused.ends_with("git fetch --unshallow"), "{refused}");
        run(&here, &["fetch", "--quiet", "--unshallow"]);
        let deployed = deployed(&here).expect("git answers");
        assert_eq!(deployed.expect("a release").version, version("0.5.0"));
    }

    #[test]
    fn a_project_does_not_go_back_from_a_release_or_from_a_commit() {
        let sample = Sample::new();
        let at = |source: Source| Release::at(sample.root(), source).expect("a release");
        let (to, commit) = (version("1.2.3"), "0a1b2c3");
        let back = |source: Source, release: &str, was: Source| {
            let record = Record {
                release: version(release),
                source: was,
                answers: Answers {
                    name: "shop".to_owned(),
                    example: false,
                },
            };
            super::back(&at(source), to, &record)
        };
        let tag = |version: &str| Source::Tag(format!("v{version}"));
        let rev = || Source::Rev(commit.to_owned());
        assert_eq!(back(tag("1.2.3"), "1.2.3", tag("1.2.3")), None);
        assert_eq!(back(tag("1.2.3"), "1.2.2", tag("1.2.2")), None);
        // Git cannot tell here which of two commits is the older.
        assert_eq!(back(tag("1.2.3"), "1.2.2", rev()), None);
        assert_eq!(back(rev(), "1.2.3", rev()), None);
        for (source, release, was, why) in [
            (
                tag("1.2.3"),
                "1.3.0",
                tag("1.3.0"),
                "on Bento v1.3.0 already, and Bento v1.2.3 is older",
            ),
            (
                tag("1.2.3"),
                "1.2.3",
                rev(),
                "on Bento at commit 0a1b2c3 already, and Bento v1.2.3 was made without that",
            ),
        ] {
            let refused = back(source, release, was).expect(why);
            assert!(refused.contains(why), "{refused}");
        }
    }

    #[test]
    fn a_release_whose_guide_leaves_it_out_is_named() {
        let sample = Sample::new();
        let release = Release::at(sample.root(), Source::Tag("v1.2.3".to_owned()));
        let said = unknown(&release.expect("a release"), version("1.2.3"));
        let why = "the upgrade guide of Bento v1.2.3 says nothing of 1.2.3";
        assert!(said.contains(why), "{said}");
    }

    #[test]
    fn a_lockfile_says_which_release_is_in_use() {
        let lock = "version = 4\n\n[[package]]\nname = \"bento-kernel\"\nversion = \"0.9.0\"\n\n\
                    [[package]]\nname = \"bento-framework\"\nversion = \"0.6.0\"\n\n\
                    [[package]]\nname = \"bento-framework\"\nversion = \"0.5.0\"\n";
        assert_eq!(locked(lock), Some(version("0.5.0")));
        assert_eq!(locked("version = 4\n"), None);
        assert_eq!(locked("<<<<<<< ours\n"), None);
    }
}
