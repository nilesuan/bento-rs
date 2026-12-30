//! What a project is told of an upgrade of its Bento, whatever made it:
//! `cargo bento update`, `cargo update`, Dependabot or a person
//! ([ADR 0203](../../../docs/adr/0203-show-a-project-what-an-upgrade-asks.md)).
//!
//! The project records in its root manifest the release that its files were
//! last updated to. `Cargo.lock` says which one it uses, and the guide in that
//! one's package what those on the way ask for. Cargo compares none of the
//! three, and may put Bento's own package in the place of one that the
//! project took over, with a warning at most: [`check`] fails instead.
//! [`Change`] says why a single deploy cannot make an upgrade, and what became
//! of the migrations of a package that the project took over or gave back.
//!
//! Neither sees whether someone made the edits that the guide asks for, nor
//! whether what is merged is deployed.

use std::{
    collections::BTreeMap,
    fmt, fs,
    io::ErrorKind,
    mem,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::{FRAMEWORK, GUIDE, Guide, Version};
use crate::{
    affected::git,
    architecture::{MODULES, is_ours, settings},
    lockfile::{LOCKFILE, Locked, Lockfile},
    metadata::{Metadata, cargo_metadata},
    migrations::{Changes, module_of},
};

/// The package of these checks. It holds none of the others, and none holds
/// it, so an update of the framework alone leaves it where it is.
const CHECKS: &str = "bento-checks";

/// The version of these checks, which is that of the release they are from.
const OWN: &str = env!("CARGO_PKG_VERSION");

/// The framework in use, where Cargo keeps it. It is asked only where the
/// versions alone do not say enough, since finding it may have Cargo fetch
/// every package.
trait Kept {
    fn guide(&self) -> Result<Guide, String>;

    /// Whether it, at the commit `at`, has all that `commit` had. `None` where
    /// git cannot tell.
    fn has(&self, at: &str, commit: &str) -> Option<bool>;
}

impl Kept for Metadata {
    fn guide(&self) -> Result<Guide, String> {
        let folder = self.folder_of(FRAMEWORK)?;
        let folder = folder.ok_or(format!("nothing here depends on {FRAMEWORK}"))?;
        let path = folder.join(GUIDE);
        let text = fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        Guide::parse(&text).map_err(|why| format!("{}: {why}", path.display()))
    }

    fn has(&self, at: &str, commit: &str) -> Option<bool> {
        super::has(&self.folder_of(FRAMEWORK).ok()??, at, commit)
    }
}

/// What is wrong with the Bento that the project at `root` uses.
pub(super) fn check(root: &Path, metadata: &Metadata) -> Result<Vec<String>, String> {
    let members = metadata.packages.iter().filter(|it| is_ours(&it.name));
    let members = members.map(|package| {
        let folder = package.manifest_path.parent().unwrap_or(Path::new(""));
        let folder = folder.strip_prefix(&metadata.workspace_root);
        Member {
            name: package.name.clone(),
            version: package.version.clone(),
            folder: folder.unwrap_or(Path::new("")).to_path_buf(),
        }
    });
    let held = Held {
        record: settings(&metadata.metadata),
        members: members.collect(),
        lockfile: lockfile(root)?,
    };
    let checks = Version::parse(OWN).ok_or(format!("these checks are of no release: {OWN}"))?;
    Ok(held.findings(checks, metadata))
}

/// A project that takes Bento as packages.
pub(crate) struct Project<'a> {
    root: &'a Path,
    metadata: Metadata,
}

impl<'a> Project<'a> {
    /// The one at `root`, if it is one.
    pub(crate) fn of(root: &'a Path) -> Result<Option<Self>, String> {
        let metadata = cargo_metadata(root)?;
        Ok(is_project(&metadata).then_some(Self { root, metadata }))
    }

    /// The change to it since it left `base`, the branch that releases are
    /// built from.
    pub(crate) fn change(&'a self, base: &'a str) -> Result<Change<'a>, String> {
        let root = self.root;
        let fork = git(root, &["merge-base", base, "HEAD"])?;
        let prefix = git(root, &["rev-parse", "--show-prefix"])?;
        let fork = format!("{}:{}", fork.trim(), prefix.trim_end_matches('\n'));
        let there = format!("{fork}{LOCKFILE}");
        // A project that is new, or that committed none, has nothing there.
        let before = if git(root, &["cat-file", "-e", &there]).is_ok() {
            Lockfile::parse(&git(root, &["show", &there])?)
        } else {
            Lockfile::default()
        };
        Ok(Change {
            project: self,
            base,
            fork,
            before,
            now: lockfile(root)?,
        })
    }
}

/// A change to a project, from where it left a base.
pub(crate) struct Change<'a> {
    project: &'a Project<'a>,
    base: &'a str,
    /// The project where the change left the base, as git names it: what
    /// follows is a path from the project's root.
    fork: String,
    before: Lockfile,
    now: Lockfile,
}

impl Change<'_> {
    /// Why one deploy cannot take the program from the Bento that the base has
    /// to the one that it has now, if it cannot: the two then run on one
    /// database, which the newer one has migrated.
    pub(crate) fn refused(&self) -> Option<String> {
        let (was, now) = (newest(&self.before)?.was(), newest(&self.now)?);
        refusal(self.base, &was, &now, &self.project.metadata)
    }

    /// Leaves in `changes` what the project does to migrations of its own, and
    /// says what is wrong with what it does to those of Bento's packages that
    /// it took over.
    ///
    /// A package that it gives back takes its migrations along. The program
    /// then runs those of Bento's own package, which have to be the same.
    pub(crate) fn of_copies(&self, changes: &mut Changes) -> Result<Vec<String>, String> {
        let mut touched = mem::take(&mut changes.edited);
        changes.removed.retain(|module, migrations| {
            let is_ours = MODULES.contains(&module.as_str());
            if is_ours {
                touched.append(migrations);
            }
            !is_ours
        });

        let mut lost = Vec::new();
        for path in touched {
            let module = module_of(&path).filter(|it| MODULES.contains(&it.as_str()));
            let Some(package) = module.map(|module| format!("bento-{module}-infrastructure"))
            else {
                changes.edited.push(path);
                continue;
            };
            let metadata = &self.project.metadata;
            if metadata.packages.iter().any(|it| it.name == package) {
                changes.edited.push(path);
            } else if !self.is_in(&package, &path)? {
                lost.push(format!(
                    "{}: this migration is merged already, on {base}, and {package}, which takes \
                     the place of the project's copy, has none like it: a server whose database \
                     ran it refuses to start. Keep the copy, as it is on {base}.",
                    path.display(),
                    base = self.base,
                ));
            }
        }
        Ok(lost)
    }

    /// Whether `package`, which the program is built from, has the migration
    /// that was at `path` in the project.
    fn is_in(&self, package: &str, path: &Path) -> Result<bool, String> {
        let folder = self.project.metadata.folder_in_use(package)?;
        let (Some(folder), Some(file)) = (folder, path.file_name()) else {
            return Ok(false);
        };
        let theirs = fs::read_to_string(folder.join("migrations").join(file));
        let ours = git(
            self.project.root,
            &["show", &format!("{}{}", self.fork, path.display())],
        );
        Ok(theirs.is_ok_and(|theirs| ours.is_ok_and(|ours| ours == theirs)))
    }
}

/// Whether the workspace is a project that takes Bento as packages: it
/// records a release, or takes one of them from outside, as even a project
/// does that has a copy of the framework. Bento's own repository, and a copy
/// of it, do neither.
pub(super) fn is_project(metadata: &Metadata) -> bool {
    let is_here = |name: &str| metadata.packages.iter().any(|it| it.name == name);
    let mut dependencies = metadata.packages.iter().flat_map(|it| &it.dependencies);
    !settings(&metadata.metadata)["release"].is_null()
        || dependencies.any(|it| is_ours(&it.name) && !is_here(&it.name))
}

/// The lockfile of the workspace at `root`: an empty one before anything of
/// it was built.
fn lockfile(root: &Path) -> Result<Lockfile, String> {
    match fs::read_to_string(root.join(LOCKFILE)) {
        Ok(text) => Ok(Lockfile::parse(&text)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Lockfile::default()),
        Err(err) => Err(format!("{LOCKFILE}: {err}")),
    }
}

/// A package of Bento's that is a crate of the project's workspace.
struct Member {
    name: String,
    version: String,
    /// From the workspace's root.
    folder: PathBuf,
}

/// What a project holds of Bento, and records of it.
struct Held<'a> {
    /// `[workspace.metadata.bento]` of its root manifest.
    record: &'a Value,
    members: Vec<Member>,
    lockfile: Lockfile,
}

/// The Bento that a project uses.
pub(super) struct InUse<'a> {
    version: Version,
    /// One of its packages.
    package: &'a Locked,
}

impl<'a> InUse<'a> {
    /// The commit, where the project names one, or a branch, and no release.
    fn commit(&self) -> Option<&'a str> {
        let source = self.package.source.as_deref()?;
        let commit = self.package.commit()?;
        (!source.contains("?tag=")).then_some(commit)
    }

    /// The same, for a project that had it.
    pub(super) fn was(&self) -> Was<'a> {
        Was {
            version: self.version,
            commit: self.commit(),
        }
    }

    /// Whether this is older than `was`, or made without it: a database that
    /// the other migrated stops a server on this one.
    fn lacks(&self, was: &Was, kept: &dyn Kept) -> bool {
        if self.version < was.version {
            return true;
        }
        let at = self.package.commit();
        let Some(commit) = was
            .commit
            .filter(|it| !at.is_some_and(|at| at.starts_with(it)))
        else {
            return false;
        };
        let has = at.and_then(|at| kept.has(at, commit));
        // A commit has the version of the last release before it.
        has.map_or(
            self.commit().is_none() && self.version == was.version,
            |has| !has,
        )
    }
}

/// A Bento that a project had: a release, or the commit that it named.
pub(super) struct Was<'a> {
    version: Version,
    commit: Option<&'a str>,
}

impl fmt::Display for Was<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.commit {
            Some(commit) => write!(f, "Bento at commit {commit}"),
            None => write!(f, "Bento {}", self.version),
        }
    }
}

impl Held<'_> {
    /// The packages of Bento's that the project is built from: those from
    /// outside, and those that it took over.
    ///
    /// A package in a folder has no source in the lockfile. So where all of
    /// Bento is in one, a checkout on this machine, those that the project took
    /// over are the crates of its workspace.
    fn packages(&self) -> (Vec<&Locked>, Vec<&Locked>) {
        let packages = self.lockfile.packages.iter();
        let packages = packages.filter(|it| is_ours(&it.name));
        let from_a_checkout = packages.clone().all(|it| it.source.is_none());
        packages.partition(|package| {
            let is_member =
                |member: &Member| member.name == package.name && member.version == package.version;
            package.source.is_some() || from_a_checkout && !self.members.iter().any(is_member)
        })
    }

    fn findings(&self, checks: Version, kept: &dyn Kept) -> Vec<String> {
        let (outside, taken_over) = self.packages();
        let in_use = match in_use(&outside) {
            Ok(in_use) => in_use,
            Err(mixed) => return vec![mixed],
        };
        let mut found = Vec::new();
        let recorded = match self.recorded(checks, in_use.as_ref()) {
            Ok(recorded) => recorded,
            Err(unreadable) => {
                found.push(unreadable);
                None
            }
        };
        let Some(in_use) = in_use else {
            return found;
        };
        if !checks.same_minor(in_use.version) {
            found.push(format!(
                "These checks, {CHECKS} {checks}, are of another release than the Bento that the \
                 project uses, {}: they cannot tell what that one asks of it, and may refuse what \
                 it allows. Run `cargo bento update`, which gives every package of Bento's one \
                 release.",
                in_use.version
            ));
        }
        let used = in_use.was();
        // A checkout holds what its owner last put there, whatever its version.
        let recorded = recorded.filter(|_| in_use.package.source.is_some());
        let was = recorded.map(|version| Was {
            version,
            commit: self.rev(),
        });
        if let Some(was) = was.filter(|was| in_use.lacks(was, kept)) {
            let how = if in_use.version < was.version {
                "is older"
            } else {
                "was made without that"
            };
            found.push(format!(
                "The project's files were last updated to {was}, and it uses {used}, which {how}. \
                 Where the first has migrated a database, a server on the second stops as it \
                 starts to migrate that. In the root Cargo.toml, give Bento's packages the first \
                 again, or a release that has all of it. To take back an update that was never \
                 deployed, revert all of it, with what [workspace.metadata.bento] says of it."
            ));
            return found;
        }
        let behind = self.behind(&in_use, &outside, &taken_over);
        if behind.is_empty()
            && let Some(recorded) = recorded
        {
            found.extend(self.not_shown(recorded, &in_use, &taken_over, kept));
        }
        found.extend(behind);
        found
    }

    /// The commit that the project's files were last updated to, where that is
    /// no release.
    fn rev(&self) -> Option<&str> {
        self.record["rev"].as_str().filter(|rev| !rev.is_empty())
    }

    /// The release that the project's files were last updated to, or what to
    /// write where it says none.
    fn recorded(&self, checks: Version, in_use: Option<&InUse>) -> Result<Option<Version>, String> {
        let said = match &self.record["release"] {
            Value::Null => "has no `release`".to_owned(),
            Value::String(release) => match Version::parse(release) {
                Some(version) => return Ok(Some(version)),
                None => format!("has `release = \"{release}\"`, which is no release of Bento's"),
            },
            // The check of the table's settings refuses it.
            _ => return Ok(None),
        };
        let version = in_use.map_or(checks, |in_use| in_use.version);
        let commit = in_use
            .and_then(InUse::commit)
            .map_or_else(String::new, |commit| format!(" and `rev = \"{commit}\"`"));
        Err(format!(
            "[workspace.metadata.bento] in the root Cargo.toml {said}, so nothing can tell what \
             an upgrade of Bento asks of this project. Write there the release that the \
             project's files were last updated to: `release = \"{version}\"`{commit}, where they \
             have all that the Bento in use asks for. `cargo bento new` writes it, and \
             `cargo bento update` goes on from it."
        ))
    }

    /// The packages that the project took over, and that lack what a release
    /// changed, or that it does not use.
    fn behind(&self, in_use: &InUse, outside: &[&Locked], taken_over: &[&Locked]) -> Vec<String> {
        let unused = self.lockfile.unused.iter().filter(|it| is_ours(&it.name));
        let mut copies: Vec<&Locked> = taken_over.iter().copied().chain(unused).collect();
        copies.sort();
        copies.dedup_by(|a, b| a.name == b.name);
        let mut found = Vec::new();
        for copy in copies {
            let member = self.members.iter().find(|member| member.name == copy.name);
            let folder = member.map_or_else(String::new, |member| {
                format!(" ({})", member.folder.display())
            });
            let (name, theirs) = (&copy.name, in_use.version);
            let in_its_place = outside.iter().find(|it| it.name == *name);
            let is_unused = self.lockfile.unused.iter().any(|it| it.name == *name);
            if copy.version != theirs.to_string() {
                let so = if in_its_place.is_some() || is_unused {
                    "Cargo puts Bento's own package in its place, without your changes"
                } else {
                    "it lacks what changed since, which may be the fix of a vulnerability"
                };
                found.push(format!(
                    "{name}{folder}, which the project took over, is of Bento {}, and the project \
                     uses {theirs}: {so}. Run `cargo bento update`, which brings what a release \
                     changed into the copy.",
                    copy.version
                ));
            } else if in_its_place.is_some() || is_unused {
                let patch = in_its_place.and_then(|it| it.source.as_deref());
                let patch = patch.map_or("crates-io".to_owned(), |source| {
                    let url = source
                        .strip_prefix("git+")
                        .and_then(|it| it.split(['?', '#']).next());
                    url.map_or("crates-io".to_owned(), |url| format!("\"{url}\""))
                });
                found.push(format!(
                    "{name}{folder}, which the project took over, is not what the program is \
                     built from: Bento's own package is. Name the copy in the root Cargo.toml, \
                     under `[patch.{patch}]`: `{name} = {{ path = \"{}\" }}`.",
                    member
                        .map_or(Path::new("<its folder>"), |member| &member.folder)
                        .display()
                ));
            }
        }
        found
    }

    /// That the project uses a Bento which asks for something that nobody was
    /// shown, or may: only `cargo bento update` shows it, and records that.
    fn not_shown(
        &self,
        recorded: Version,
        in_use: &InUse,
        taken_over: &[&Locked],
        kept: &dyn Kept,
    ) -> Option<String> {
        let used = in_use.version;
        if let Some(commit) = in_use.commit() {
            let rev = self.rev();
            if rev.is_none_or(|rev| !commit.starts_with(rev)) {
                let last = match rev {
                    None => format!("{recorded}, a release"),
                    Some(rev) => format!("commit {rev}"),
                };
                return Some(format!(
                    "The project uses Bento at commit {commit}, and its files were last updated to \
                     {last}: nobody was shown what changed on the way. Run \
                     `cargo bento update --rev {commit}`, which makes the changes that it can, \
                     shows the rest, and records the commit."
                ));
            }
        }
        if recorded == used {
            return None;
        }
        let run = "Run `cargo bento update`, which makes the changes that it can, shows the rest, \
                   and records the release.";
        let start = format!(
            "The project's files were last updated to Bento {recorded}, and it uses {used}"
        );
        if !taken_over.is_empty() {
            let names: Vec<&str> = taken_over.iter().map(|it| it.name.as_str()).collect();
            return Some(format!(
                "{start}, with a copy of its own of {}. Whatever version its manifest says, a \
                 copy lacks what the releases on the way changed until `cargo bento update` \
                 brings that into it. {run}",
                names.join(", ")
            ));
        }
        let guide = match kept.guide() {
            Ok(guide) => guide,
            Err(why) => {
                return Some(format!(
                    "{start}, and nothing can tell what the releases on the way ask for: {why}. \
                     {run}"
                ));
            }
        };
        if guide.last_that_asks(used)? <= recorded {
            return None;
        }
        let asked: Vec<String> = guide
            .passed(recorded, used)
            .into_iter()
            .filter(|section| !section.asks.is_empty())
            .filter_map(|section| {
                Some(format!(
                    "{} ({})",
                    section.version?,
                    section.asks.join("; ")
                ))
            })
            .collect();
        Some(format!(
            "{start}, and nobody was shown what the releases on the way ask for: {}. {run}",
            asked.join(", ")
        ))
    }
}

/// The Bento that `packages`, those from outside a project, are of: `None`
/// without one, as before the project was built.
fn in_use<'a>(packages: &[&'a Locked]) -> Result<Option<InUse<'a>>, String> {
    let mut releases: BTreeMap<(&str, Option<&str>), Vec<&'a Locked>> = BTreeMap::new();
    for package in packages.iter().filter(|it| it.name != CHECKS) {
        let release = (package.version.as_str(), package.source.as_deref());
        releases.entry(release).or_default().push(package);
    }
    if releases.len() > 1 {
        let listed = releases.iter().map(|((version, source), packages)| {
            let named = packages.iter().take(3).map(|it| it.name.as_str());
            let mut named = named.collect::<Vec<_>>().join(", ");
            if packages.len() > 3 {
                named += &format!(" and {} more", packages.len() - 3);
            }
            let twice = releases.keys().filter(|(it, _)| it == version).count() > 1;
            let source = source.filter(|_| twice);
            let from = source.map_or_else(String::new, |source| format!(" from {source}"));
            format!("{version}{from} ({named})")
        });
        return Err(format!(
            "{LOCKFILE} has packages of more than one release of Bento: {}. They are released \
             together, and a type of one release is another type in the next. Run \
             `cargo bento update`, which gives every package of Bento's one release.",
            listed.collect::<Vec<_>>().join(", ")
        ));
    }
    let Some(package) = releases.into_values().flatten().next() else {
        return Ok(None);
    };
    match Version::parse(&package.version) {
        Some(version) => Ok(Some(InUse { version, package })),
        None => Err(format!(
            "{LOCKFILE} has {} {}, which is no release of Bento's, such as 0.5.0, so nothing can \
             tell what an upgrade asks of this project. In the root Cargo.toml, give Bento's \
             packages a release.",
            package.name, package.version
        )),
    }
}

/// The newest Bento that a workspace takes from outside, as its lockfile says.
/// These checks have nothing in the database.
pub(super) fn newest(lockfile: &Lockfile) -> Option<InUse<'_>> {
    let packages = lockfile.packages.iter();
    packages
        .filter(|it| is_ours(&it.name) && it.name != CHECKS && it.source.is_some())
        .filter_map(|package| {
            let version = Version::parse(&package.version)?;
            Some(InUse { version, package })
        })
        .max_by_key(|it| it.version)
}

/// Why one deploy cannot take a program from the Bento that it was on, on
/// `base`, to `now`, if it cannot.
fn refusal(base: &str, was: &Was, now: &InUse, kept: &dyn Kept) -> Option<String> {
    let to = now.was();
    if now.lacks(was, kept) {
        return Some(format!(
            "This change takes the project back to {to}, from {was} on {base}. Where that has \
             migrated a database, a server on the other stops as it starts to migrate it. Keep \
             {was}, or take a release that has all of it. To roll back a deploy, run the image \
             from before it, with `DATABASE_RUN_MIGRATIONS=false`. What is merged counts as \
             deployed here. Only who deploys this project can know that nothing ever ran {was}: \
             they may merge this in spite of the check, once it passes with the last commit that \
             was deployed, `cargo xtask migrations --base <commit>`."
        ));
    }
    let (before, version) = (was.version, now.version);
    if version == before {
        return None;
    }
    let start = format!("This change takes the project from {was}, on {base}, to {to}");
    let guide = match kept.guide() {
        Ok(guide) => guide,
        Err(why) => {
            return Some(format!(
                "{start}, and nothing can tell whether one deploy can: {why}."
            ));
        }
    };
    // A commit after a release has what no release has yet.
    let mut sections = guide.sections.iter();
    let section = match now.commit() {
        Some(_) => sections.next(),
        None => sections.find(|section| section.version == Some(version)),
    };
    let Some(section) = section else {
        return Some(format!(
            "{start}, and nothing can tell whether one deploy can: {GUIDE} of the {FRAMEWORK} in \
             use has no section for {version}."
        ));
    };
    if section.from <= before {
        return None;
    }
    let first = match guide.furthest(before) {
        Some(first) => format!(
            "Go to {first} first, which is where `cargo bento update` stops. Once that is deployed, \
             go on"
        ),
        None => "Take the releases in between one by one, each with a deploy of its own".to_owned(),
    };
    Some(format!(
        "{start}, which one deploy cannot: that takes a project there from {} or later, since both \
         releases run on one database until the deploy ends, and a migration on the way takes \
         away what the older one still reads. {first}.",
        section.from
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{Fixture, migrations::changes};

    const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
    const COMMIT: &str = "0a1b2c3d4e5f60718293a4b5c6d7e8f901234567";

    /// A copy of one of Bento's packages, and the folder that it is in.
    const COPY: (&str, &str) = ("bento-users-application", "modules/users/application");

    const TEXT: &str = "\
## Unreleased

One deploy takes a project here from 0.7.0 or later.

Nothing to do.

## 0.7.0

One deploy takes a project here from 0.6.0 or later.

### Say why

- **Likely to matter:** very.
- **Search for:** `Actor::system()`
- **Do:** say why.

## 0.6.0

One deploy takes a project here from 0.5.0 or later.

### Name the file

- **Likely to matter:** a little.
- **Search for:** `one`
- **Do:** `two`

### Name the folder

- **Likely to matter:** a little.
- **Search for:** `one`
- **Do:** `two`

## 0.5.1

One deploy takes a project here from 0.5.0 or later.

Nothing to do.

## 0.5.0

One deploy takes a project here from 0.4.0 or later.

Nothing to do.
";

    /// The framework of a test.
    struct Told {
        guide: Result<&'static str, &'static str>,
        /// The commits that it was made from, if git can tell.
        made_from: Option<&'static [&'static str]>,
    }

    impl Kept for Told {
        fn guide(&self) -> Result<Guide, String> {
            Guide::parse(self.guide?)
        }

        fn has(&self, _: &str, commit: &str) -> Option<bool> {
            let made_from = self.made_from?;
            Some(made_from.iter().any(|it| it.starts_with(commit)))
        }
    }

    /// One that Cargo did not get from git.
    const TOLD: Told = Told {
        guide: Ok(TEXT),
        made_from: None,
    };

    const UNREAD: Told = Told {
        guide: Err("no such file"),
        made_from: None,
    };

    fn version(text: &str) -> Version {
        Version::parse(text).expect("a version")
    }

    fn tag(version: &str) -> String {
        format!("git+https://example.com/repository?tag=v{version}#{COMMIT}")
    }

    fn locked(name: &str, version: &str, source: Option<&str>) -> Locked {
        Locked {
            name: name.to_owned(),
            version: version.to_owned(),
            source: source.map(str::to_owned),
        }
    }

    /// The packages of a project that takes Bento, of `version`, from `source`.
    fn taking(version: &str, source: Option<&str>) -> Vec<Locked> {
        let mut packages = vec![
            locked("serde", "1.0.0", Some(CRATES_IO)),
            locked("server", "0.1.0", None),
        ];
        let names = [FRAMEWORK, "bento-kernel", COPY.0, CHECKS];
        packages.extend(names.map(|name| locked(name, version, source)));
        packages
    }

    /// `packages`, with a copy that the project took over, of `version`, in the
    /// place of Bento's own, as Cargo has it for a `[patch]`.
    fn with_a_copy(mut packages: Vec<Locked>, version: &str) -> Vec<Locked> {
        packages.retain(|it| it.name != COPY.0);
        packages.push(locked(COPY.0, version, None));
        packages
    }

    /// What the check says of a project that records `record` and is built
    /// from `packages`, where the checks are of the framework's release.
    fn found(record: &Value, packages: Vec<Locked>) -> Vec<String> {
        let framework = packages.iter().find(|it| it.name == FRAMEWORK);
        let checks = framework.map_or("0.5.0".to_owned(), |it| it.version.clone());
        found_by(&checks, record, packages, Vec::new())
    }

    fn found_by(
        checks: &str,
        record: &Value,
        packages: Vec<Locked>,
        unused: Vec<Locked>,
    ) -> Vec<String> {
        let copy = packages
            .iter()
            .find(|it| it.name == COPY.0 && it.source.is_none());
        let member = copy.map(|copy| Member {
            name: COPY.0.to_owned(),
            version: copy.version.clone(),
            folder: COPY.1.into(),
        });
        let held = Held {
            record,
            members: member.into_iter().collect(),
            lockfile: Lockfile { packages, unused },
        };
        held.findings(version(checks), &TOLD)
    }

    #[track_caller]
    fn one<'a>(found: &'a [String], said: &[&str]) -> &'a str {
        assert_eq!(found.len(), 1, "{found:#?}");
        for said in said {
            assert!(found[0].contains(said), "{said}\n\n{found:#?}");
        }
        &found[0]
    }

    #[test]
    fn a_project_is_told_of_what_a_release_asks_and_of_nothing_else() {
        for source in [&tag("9.9.9"), CRATES_IO] {
            let after = |recorded: &str, used: &str| {
                found(&json!({ "release": recorded }), taking(used, Some(source)))
            };
            // The release that the files are of, and a patch that asks for
            // nothing, which `cargo update` alone may bring.
            for (recorded, used) in [
                ("0.5.0", "0.5.0"),
                ("0.5.0", "0.5.1"),
                ("0.6.0", "0.6.3"),
                ("0.7.0", "0.7.0"),
            ] {
                assert_eq!(after(recorded, used), [""; 0], "{recorded} to {used}");
            }
            let two = after("0.5.1", "0.7.0");
            one(
                &two,
                &[
                    "last updated to Bento 0.5.1, and it uses 0.7.0",
                    "ask for: 0.6.0 (Name the file; Name the folder), 0.7.0 (Say why).",
                    "Run `cargo bento update`",
                ],
            );
            one(&after("0.6.0", "0.7.1"), &["ask for: 0.7.0 (Say why)."]);
        }
    }

    #[test]
    fn a_project_does_not_go_back() {
        let back = found(
            &json!({ "release": "0.6.0" }),
            taking("0.5.1", Some(CRATES_IO)),
        );
        one(
            &back,
            &[
                "last updated to Bento 0.6.0, and it uses Bento 0.5.1, which is older.",
                "revert all of it, with what [workspace.metadata.bento] says of it.",
            ],
        );
    }

    /// The version does not tell a commit from the release before it.
    #[test]
    fn a_project_on_a_commit_goes_on_to_what_was_made_from_it() {
        const RECORDED: &str = "9f8e7d6";
        let record = json!({ "release": "0.5.0", "rev": RECORDED });
        let found = |used: &str, source: &str, made_from: Option<&'static [&'static str]>| {
            let held = Held {
                record: &record,
                members: Vec::new(),
                lockfile: Lockfile {
                    packages: taking(used, Some(source)),
                    unused: Vec::new(),
                },
            };
            let kept = Told { made_from, ..TOLD };
            held.findings(version(used), &kept)
        };
        let back = &[
            "last updated to Bento at commit 9f8e7d6, and it uses Bento 0.5.0, which was made \
             without that",
        ];
        // The release before it, from git and from crates.io.
        one(&found("0.5.0", &tag("0.5.0"), Some(&[])), back);
        one(&found("0.5.0", &tag("0.5.0"), None), back);
        one(&found("0.5.0", CRATES_IO, None), back);
        // The release itself, and the one after it.
        assert_eq!(found("0.5.0", &tag("0.5.0"), Some(&[RECORDED])), [""; 0]);
        assert_eq!(found("0.5.1", &tag("0.5.1"), Some(&[RECORDED])), [""; 0]);
        assert_eq!(found("0.5.1", &tag("0.5.1"), None), [""; 0]);
        // A patch of the release alone.
        one(
            &found("0.5.1", &tag("0.5.1"), Some(&[])),
            &["it uses Bento 0.5.1, which was made without that"],
        );
        // An older commit, and a newer one, that nobody was shown.
        let commit = format!("git+https://example.com/repository?rev=0a1b#{COMMIT}");
        one(
            &found("0.5.0", &commit, Some(&[])),
            &[
                "it uses Bento at commit 0a1b2c3d",
                "which was made without that",
            ],
        );
        one(
            &found("0.5.0", &commit, Some(&[RECORDED])),
            &["Run `cargo bento update --rev 0a1b2c3d"],
        );
    }

    #[test]
    fn a_guide_that_cannot_be_read_matters_only_where_the_versions_do_not_say_enough() {
        let held = |recorded: &str, used: &str| {
            let record = json!({ "release": recorded });
            let held = Held {
                record: &record,
                members: Vec::new(),
                lockfile: Lockfile {
                    packages: taking(used, Some(CRATES_IO)),
                    unused: Vec::new(),
                },
            };
            held.findings(version(used), &UNREAD)
        };
        assert_eq!(held("0.5.1", "0.5.1"), [""; 0]);
        one(&held("0.6.0", "0.5.1"), &["which is older"]);
        one(
            &held("0.5.0", "0.5.1"),
            &["nothing can tell what the releases on the way ask for: no such file. Run"],
        );
    }

    #[test]
    fn a_package_taken_over_is_of_the_release_in_use_and_the_program_is_built_from_it() {
        let record = |release: &str| json!({ "release": release });
        let named = "bento-users-application (modules/users/application), which the project took \
                     over, is";

        // From git, Cargo takes the copy whatever its version is.
        let git = |used: &str, copy: &str| with_a_copy(taking(used, Some(&tag(used))), copy);
        assert_eq!(found(&record("0.5.1"), git("0.5.1", "0.5.1")), [""; 0]);
        one(
            &found(&record("0.5.0"), git("0.5.1", "0.5.0")),
            &[
                named,
                "of Bento 0.5.0, and the project uses 0.5.1: it lacks what changed since",
                "Run `cargo bento update`",
            ],
        );
        // With the version in its manifest raised by hand, it lacks the same.
        one(
            &found(&record("0.5.0"), git("0.5.1", "0.5.1")),
            &[
                "last updated to Bento 0.5.0, and it uses 0.5.1, with a copy of its own of \
                 bento-users-application.",
                "Run `cargo bento update`",
            ],
        );

        // Also one in a folder that is outside the workspace.
        let outside = |copy: &str| {
            let held = Held {
                record: &record("0.5.1"),
                members: Vec::new(),
                lockfile: Lockfile {
                    packages: git("0.5.1", copy),
                    unused: Vec::new(),
                },
            };
            held.findings(version("0.5.1"), &TOLD)
        };
        assert_eq!(outside("0.5.1"), [""; 0]);
        one(
            &outside("0.5.0"),
            &["bento-users-application, which the project took over, is of Bento 0.5.0"],
        );

        // From crates.io, it takes its own back, and so the lockfile has both.
        let mut both = taking("0.5.1", Some(CRATES_IO));
        both.push(locked(COPY.0, "0.5.0", None));
        one(
            &found(&record("0.5.0"), both.clone()),
            &[
                named,
                "0.5.1: Cargo puts Bento's own package in its place, without your changes.",
            ],
        );
        // As it has where the root manifest names no copy.
        both.retain(|it| it.version != "0.5.0");
        both.push(locked(COPY.0, "0.5.1", None));
        one(
            &found(&record("0.5.1"), both),
            &[
                named,
                "under `[patch.crates-io]`: `bento-users-application = { path = \
                 \"modules/users/application\" }`.",
            ],
        );
        let mut both = taking("0.5.1", Some(&tag("0.5.1")));
        both.push(locked(COPY.0, "0.5.1", None));
        one(
            &found(&record("0.5.1"), both),
            &["under `[patch.\"https://example.com/repository\"]`"],
        );

        // One that is no crate of the workspace is among the unused patches.
        let packages = taking("0.5.1", Some(CRATES_IO));
        let unused = |version: &str| vec![locked(COPY.0, version, None)];
        let found =
            |version| found_by("0.5.1", &record("0.5.1"), packages.clone(), unused(version));
        one(
            &found("0.5.0"),
            &["is of Bento 0.5.0", "Bento's own package in its place"],
        );
        one(&found("0.5.1"), &["is not what the program is built from"]);
    }

    /// One that is as it should be hides none that is not.
    #[test]
    fn each_package_taken_over_is_looked_at_for_itself() {
        let record = json!({ "release": "0.5.1" });
        let names = ["bento-kernel", COPY.0];
        let found = |source: Option<&str>, copies: [&str; 2], unused: Vec<Locked>| {
            let mut packages = taking("0.5.1", source);
            packages.retain(|it| !names.contains(&it.name.as_str()));
            let copies = [0, 1].map(|at| locked(names[at], copies[at], None));
            packages.extend(copies.clone());
            let held = Held {
                record: &record,
                members: copies
                    .map(|copy| Member {
                        folder: Path::new("modules").join(&copy.name),
                        name: copy.name,
                        version: copy.version,
                    })
                    .into(),
                lockfile: Lockfile { packages, unused },
            };
            held.findings(version("0.5.1"), &TOLD)
        };
        for source in [Some(&*tag("0.5.1")), None] {
            assert_eq!(found(source, ["0.5.1", "0.5.1"], Vec::new()), [""; 0]);
            for (copies, name) in [
                (["0.5.0", "0.5.1"], names[0]),
                (["0.5.1", "0.5.0"], names[1]),
            ] {
                let behind = found(source, copies, Vec::new());
                let said = format!(
                    "{name} (modules/{name}), which the project took over, is of Bento 0.5.0"
                );
                one(&behind, &[&said]);
            }
            let both = found(source, ["0.5.0", "0.5.0"], Vec::new());
            assert_eq!(both.len(), 2, "{both:#?}");
        }

        let unused = vec![locked("bento-web", "0.5.1", None)];
        let left_out = found(Some(&tag("0.5.1")), ["0.5.1", "0.5.1"], unused);
        one(
            &left_out,
            &["bento-web, which the project took over, is not what the program is built from"],
        );
    }

    #[test]
    fn every_package_is_of_one_release_but_the_checks_whose_patch_may_differ() {
        let record = json!({ "release": "0.5.0" });
        let mut packages = taking("0.5.0", Some(CRATES_IO));
        packages.push(locked("bento-kernel", "0.6.0", Some(CRATES_IO)));
        packages.push(locked("bento-web", "0.6.0", Some(CRATES_IO)));
        one(
            &found(&record, packages),
            &[
                "0.5.0 (bento-framework, bento-kernel, bento-users-application), 0.6.0 \
                 (bento-kernel, bento-web).",
                "Run `cargo bento update`, which gives every package of Bento's one release.",
            ],
        );
        // A tag and a commit after it are two sources of one version.
        let rev = format!("git+https://example.com/repository?rev=0a1b#{COMMIT}");
        let mut packages = taking("0.5.0", Some(&tag("0.5.0")));
        packages.push(locked("bento-kernel", "0.5.0", Some(&rev)));
        one(
            &found(&record, packages),
            &["0.5.0 from git+https://example.com/repository?rev=0a1b#"],
        );

        let of_the_checks = |checks: &str| {
            let mut packages = taking("0.5.0", Some(CRATES_IO));
            packages.retain(|it| it.name != CHECKS);
            packages.push(locked(CHECKS, checks, Some(CRATES_IO)));
            found_by(checks, &record, packages, Vec::new())
        };
        assert_eq!(of_the_checks("0.5.3"), [""; 0]);
        one(
            &of_the_checks("0.6.0"),
            &[
                "bento-checks 0.6.0, are of another release than the Bento that the project uses, \
                 0.5.0",
                "Run `cargo bento update`",
            ],
        );
    }

    #[test]
    fn a_commit_is_the_one_that_the_project_records() {
        let at = |reference: &str| {
            let source = format!("git+https://example.com/repository{reference}#{COMMIT}");
            taking("0.5.0", Some(&source))
        };
        for rev in [COMMIT, "0a1b2c3"] {
            let record = json!({ "release": "0.5.0", "rev": rev });
            assert_eq!(found(&record, at("?rev=0a1b2c3")), [""; 0], "{rev}");
            // As what a branch had when Cargo last looked.
            assert_eq!(found(&record, at("?branch=main")), [""; 0], "{rev}");
        }
        for (record, last) in [
            (
                json!({ "release": "0.5.0", "rev": "9f8e7d6" }),
                "to commit 9f8e7d6:",
            ),
            (
                json!({ "release": "0.5.0", "rev": "" }),
                "to 0.5.0, a release:",
            ),
            (json!({ "release": "0.5.0" }), "to 0.5.0, a release:"),
        ] {
            let run = format!("Run `cargo bento update --rev {COMMIT}`");
            for reference in ["?rev=0a1b2c3", "?branch=main", ""] {
                one(&found(&record, at(reference)), &[last, &run]);
            }
        }
        // And what it asked for before was shown.
        let record = json!({ "release": "0.5.0", "rev": COMMIT });
        let mut packages = at("?rev=0a1b2c3");
        for package in &mut packages {
            package.version = package.version.replace("0.5.0", "0.6.0");
        }
        one(&found(&record, packages), &["ask for: 0.6.0"]);
    }

    /// Its owner moves the checkout, and no release says when.
    #[test]
    fn of_a_checkout_only_the_packages_taken_over_are_compared() {
        for recorded in ["0.4.0", "0.6.0", "0.7.0"] {
            let record = json!({ "release": recorded, "path": "/work/checkout" });
            let mut packages = taking("0.6.0", None);
            packages.retain(|it| it.name != COPY.0);
            assert_eq!(found(&record, packages.clone()), [""; 0], "{recorded}");

            packages.push(locked(COPY.0, "0.6.0", None));
            assert_eq!(found(&record, packages.clone()), [""; 0], "{recorded}");
            packages.pop();
            packages.push(locked(COPY.0, "0.5.0", None));
            one(
                &found(&record, packages),
                &["is of Bento 0.5.0, and the project uses 0.6.0"],
            );
        }
    }

    #[test]
    fn a_record_that_says_no_release_is_told_what_to_write() {
        let before = |record: Value| found(&record, Vec::new());
        assert_eq!(
            before(json!({ "release": "0.5.0" })),
            [""; 0],
            "not built yet"
        );
        one(
            &before(json!({})),
            &["has no `release`", "to: `release = \"0.5.0\"`, where"],
        );

        let used = |record: Value| found(&record, taking("0.5.1", Some(CRATES_IO)));
        for release in ["v0.5.0", "0.5", ""] {
            let said = format!("has `release = \"{release}\"`, which is no release of Bento's");
            one(
                &used(json!({ "release": release })),
                &[&said, "`release = \"0.5.1\"`, where"],
            );
        }
        // The check of what the table holds says so.
        assert_eq!(used(json!({ "release": 5 })), [""; 0]);

        let source = format!("git+https://example.com/repository?rev=0a1b#{COMMIT}");
        let commit = format!("`release = \"0.5.0\"` and `rev = \"{COMMIT}\"`, where");
        one(
            &found(&json!({}), taking("0.5.0", Some(&source))),
            &[&commit],
        );
    }

    #[test]
    fn a_version_that_is_no_release_can_be_compared_with_none() {
        let record = json!({ "release": "0.5.0" });
        let packages = taking("0.6.0-rc.1", Some(CRATES_IO));
        one(
            &found_by("0.5.0", &record, packages, Vec::new()),
            &["bento-framework 0.6.0-rc.1, which is no release of Bento's"],
        );
    }

    /// With no packages, nothing would be compared, and the check would pass.
    #[test]
    fn a_lockfile_that_cannot_be_read_is_not_taken_for_none() {
        let project = Fixture::new();
        let read = || lockfile(&project.0).map(|it| it.packages.len());
        assert_eq!(read(), Ok(0));
        project.write(&format!("{LOCKFILE}/a-folder"), "");
        let refused = read().expect_err("a folder is no lockfile");
        assert!(refused.starts_with("Cargo.lock: "), "{refused}");
    }

    #[test]
    fn these_checks_are_of_a_release() {
        assert!(Version::parse(OWN).is_some(), "{OWN}");
    }

    /// What migrates its database, and so not the checks, nor what the project
    /// took over, whose version says nothing of the rest.
    #[test]
    fn a_workspace_is_on_the_newest_release_that_it_takes_from_outside() {
        let on = |packages: Vec<Locked>| {
            let unused = Vec::new();
            let lockfile = Lockfile { packages, unused };
            newest(&lockfile).map(|it| (it.version.to_string(), it.package.name.clone()))
        };
        let theirs = Some(CRATES_IO);
        let half_upgraded = vec![
            locked("serde", "9.0.0", theirs),
            locked(COPY.0, "0.9.0", None),
            locked(CHECKS, "0.8.0", theirs),
            locked("bento-kernel", "0.7.0", theirs),
            locked(FRAMEWORK, "0.6.0", theirs),
        ];
        let kernel = ("0.7.0".to_owned(), "bento-kernel".to_owned());
        assert_eq!(on(half_upgraded), Some(kernel));
        assert_eq!(on(taking("0.6.0", None)), None, "a checkout");
    }

    #[test]
    fn one_deploy_takes_a_project_as_far_as_the_guide_says() {
        let refused = |before: &str, used: &str, source: &str| {
            let package = locked(FRAMEWORK, used, Some(source));
            let now = InUse {
                version: version(used),
                package: &package,
            };
            let was = Was {
                version: version(before),
                commit: None,
            };
            refusal("origin/main", &was, &now, &TOLD)
        };
        for (before, used) in [
            ("0.5.0", "0.5.0"),
            ("0.5.0", "0.5.1"),
            ("0.5.0", "0.6.0"),
            ("0.6.0", "0.7.0"),
        ] {
            assert_eq!(refused(before, used, CRATES_IO), None, "{before} to {used}");
            assert_eq!(
                refused(before, used, &tag(used)),
                None,
                "{before} to {used}"
            );
        }
        let far = refused("0.5.0", "0.7.0", CRATES_IO).expect("two deploys");
        for said in [
            "from Bento 0.5.0, on origin/main, to Bento 0.7.0, which one deploy cannot",
            "takes a project there from 0.6.0 or later",
            "Go to 0.6.0 first, which is where `cargo bento update` stops. Once",
        ] {
            assert!(far.contains(said), "{said}\n\n{far}");
        }
        // What a commit after 0.7.0 holds is under Unreleased.
        let commit = format!("git+https://example.com/repository?rev=0a1b#{COMMIT}");
        assert_eq!(refused("0.7.0", "0.7.0", &commit), None);
        let far = refused("0.6.0", "0.7.0", &commit).expect("two deploys");
        assert!(far.contains("Go to 0.7.0 first"), "{far}");
        let far = refused("0.3.0", "0.6.0", CRATES_IO).expect("no way named");
        assert!(
            far.contains("Take the releases in between one by one"),
            "{far}"
        );
        let unknown = refused("0.5.0", "0.8.0", CRATES_IO).expect("no section");
        assert!(unknown.contains("has no section for 0.8.0"), "{unknown}");
    }

    #[test]
    fn a_change_goes_back_to_no_release_that_lacks_what_was_merged() {
        const WAS: &str = "9f8e7d6c5b4a39281706f5e4d3c2b1a098765432";
        let refused = |(before, commit): (&str, Option<&str>),
                       (used, source): (&str, &str),
                       made_from: Option<&'static [&'static str]>| {
            let package = locked(FRAMEWORK, used, Some(source));
            let now = InUse {
                version: version(used),
                package: &package,
            };
            let was = Was {
                version: version(before),
                commit,
            };
            let kept = Told { made_from, ..TOLD };
            refusal("main", &was, &now, &kept)
        };
        let back = refused(("0.6.0", None), ("0.5.1", CRATES_IO), None).expect("no way back");
        for said in [
            "back to Bento 0.5.1, from Bento 0.6.0 on main",
            "that nothing ever ran Bento 0.6.0: they may merge this",
        ] {
            assert!(back.contains(said), "{said}\n\n{back}");
        }

        // From a commit, which its version does not tell from the release.
        let (commit, tag) = (("0.5.0", Some(WAS)), tag("0.5.0"));
        let release = ("0.5.0", tag.as_str());
        let back = refused(commit, release, Some(&[])).expect("no way back");
        let said = format!("back to Bento 0.5.0, from Bento at commit {WAS} on main");
        assert!(back.contains(&said), "{said}\n\n{back}");
        assert_eq!(refused(commit, release, Some(&[WAS])), None);
        // To another commit, where git cannot tell which is older.
        let source = format!("git+https://example.com/repository?rev=0a1b#{COMMIT}");
        let another = ("0.5.0", source.as_str());
        assert_eq!(refused(commit, another, None), None);
        assert!(refused(commit, another, Some(&[])).is_some());
        let same = ("0.5.0", Some(COMMIT));
        assert_eq!(refused(same, another, Some(&[])), None);
    }

    #[test]
    fn an_upgrade_whose_guide_cannot_be_read_is_not_let_through() {
        let package = locked(FRAMEWORK, "0.6.0", Some(CRATES_IO));
        let now = InUse {
            version: version("0.6.0"),
            package: &package,
        };
        let refused = |before: &str| {
            let was = Was {
                version: version(before),
                commit: None,
            };
            refusal("main", &was, &now, &UNREAD)
        };
        let unknown = refused("0.5.0").expect("refused");
        assert!(
            unknown.contains("nothing can tell whether one deploy can: no such file"),
            "{unknown}"
        );
        assert_eq!(refused("0.6.0"), None);
    }

    /// The folder of the copy that [`Copied`] has of a package with
    /// migrations, and those that Bento's own has.
    const COPIED: &str = "modules/access/infrastructure";
    const THEIRS: &str = "bento/access/migrations";

    /// A project with a copy of a package of a made-up Bento, all of it
    /// committed on `main`. Bento is in a folder beside it.
    struct Copied(Fixture);

    impl Copied {
        fn new(release: &str) -> Self {
            let here = Self(Fixture::new());
            let package = |name: &str, uses: &str| {
                format!("[package]\nname = \"{name}\"\n\n[dependencies]\n{uses}\n")
            };
            let framework = format!("{FRAMEWORK} = {{ path = \"../../bento/framework\" }}");
            let copied = "bento-access-infrastructure";
            let uses = format!("{copied} = {{ path = \"../access\" }}");
            for (folder, manifest) in [
                ("bento/framework", package(FRAMEWORK, &uses)),
                ("bento/access", package(copied, "")),
                ("project/server", package("server", &framework)),
                (&format!("project/{COPIED}"), package(copied, "")),
                (
                    "project/modules/access/domain",
                    package("bento-access-domain", ""),
                ),
            ] {
                here.0.write(&format!("{folder}/Cargo.toml"), &manifest);
                here.0.write(&format!("{folder}/src/lib.rs"), "");
            }
            for file in ["1_first.sql", "2_second.sql"] {
                here.0.write(&format!("{THEIRS}/{file}"), file);
                here.write(&format!("{COPIED}/migrations/{file}"), file);
            }
            let manifest = "\
[workspace]
resolver = \"3\"
members = [\"server\", \"modules/access/domain\", \"modules/access/infrastructure\"]

[workspace.metadata.bento]
release = \"0.5.0\"
";
            here.write("Cargo.toml", manifest);
            here.write("Cargo.lock", &here.lockfile(release));
            here.git(&["init", "--quiet", "--initial-branch=main"]);
            here.commit();
            here
        }

        fn root(&self) -> PathBuf {
            self.0.0.join("project")
        }

        fn write(&self, path: &str, text: &str) {
            self.0.write(&format!("project/{path}"), text);
        }

        /// One that names Bento's `release`, by its tag.
        fn lockfile(&self, release: &str) -> String {
            format!(
                "version = 4\n\n[[package]]\nname = \"{FRAMEWORK}\"\nversion = \"{release}\"\n\
                 source = \"{}\"\n",
                tag(release)
            )
        }

        fn git(&self, words: &[&str]) {
            let who = ["-c", "user.name=A", "-c", "user.email=a@example.com"];
            git(&self.root(), &[&who[..], words].concat()).expect("git does it");
        }

        fn commit(&self) {
            self.git(&["add", "--all"]);
            self.git(&["commit", "--quiet", "-m", "As it is"]);
        }

        /// Gives the package back: its folder goes, and what names it.
        fn give_back(&self) {
            fs::remove_dir_all(self.root().join(COPIED)).expect("the copy");
            let manifest = fs::read_to_string(self.root().join("Cargo.toml")).expect("a manifest");
            let without = manifest.replace(&format!(", \"{COPIED}\""), "");
            assert_ne!(manifest, without);
            self.write("Cargo.toml", &without);
            // Cargo writes one that the made-up packages fit.
            fs::remove_file(self.root().join("Cargo.lock")).expect("a lockfile");
        }

        /// What the check says of the migrations: those that are lost with
        /// the copy, and those that changed though they were merged.
        fn found(&self) -> [Vec<String>; 2] {
            self.found_since("main")
        }

        fn found_since(&self, base: &str) -> [Vec<String>; 2] {
            let root = self.root();
            let project = Project::of(&root).expect("a workspace").expect("a project");
            let mut changes = changes(&root, base).expect("what changed");
            let change = project.change(base).expect("a change");
            let lost = change.of_copies(&mut changes).expect("the packages");
            assert_eq!(changes.removed, BTreeMap::new());
            let file = |path: &Path| path.file_name().map(|it| it.to_string_lossy().into_owned());
            let lost = lost
                .iter()
                .filter_map(|it| file(Path::new(it.split(':').next()?)));
            let edited = changes.edited.iter().filter_map(|it| file(it));
            [lost.collect(), edited.collect()]
        }
    }

    const NONE: [Vec<String>; 2] = [Vec::new(), Vec::new()];

    #[test]
    fn a_package_that_is_given_back_leaves_its_migrations_to_the_original() {
        let project = Copied::new("0.5.0");
        project.give_back();
        assert_eq!(project.found(), NONE);
        // The last package of the module that the project had.
        let rest = project.root().join("modules");
        fs::rename(&rest, project.root().join("elsewhere")).expect("move it");
        let manifest = fs::read_to_string(project.root().join("Cargo.toml")).expect("a manifest");
        let moved = manifest.replace("modules/access/domain", "elsewhere/access/domain");
        project.write("Cargo.toml", &moved);
        assert_eq!(project.found(), NONE);

        // Another text under the same name, and none.
        project.0.write(&format!("{THEIRS}/1_first.sql"), "another");
        assert_eq!(project.found(), [vec!["1_first.sql".to_owned()], vec![]]);
        fs::remove_file(project.0.0.join(THEIRS).join("1_first.sql")).expect("remove it");
        assert_eq!(project.found(), [vec!["1_first.sql".to_owned()], vec![]]);
    }

    #[test]
    fn a_copy_that_has_migrations_of_the_projects_own_stays() {
        let project = Copied::new("0.5.0");
        project.write(&format!("{COPIED}/migrations/3_ours.sql"), "ours");
        project.commit();
        project.give_back();
        assert_eq!(project.found(), [vec!["3_ours.sql".to_owned()], vec![]]);
    }

    #[test]
    fn a_merged_migration_of_a_copy_never_changes() {
        let project = Copied::new("0.5.0");
        project.write(&format!("{COPIED}/migrations/1_first.sql"), "another");
        let second = project.root().join(COPIED).join("migrations/2_second.sql");
        fs::remove_file(second).expect("remove it");
        let edited = ["1_first.sql", "2_second.sql"].map(str::to_owned).to_vec();
        assert_eq!(project.found(), [vec![], edited]);
    }

    /// As [`refusal`] says to whoever knows that nothing ran the update.
    #[test]
    fn an_update_goes_back_to_the_commit_that_is_deployed() {
        let project = Copied::new("0.5.0");
        project.git(&["tag", "deployed"]);
        let third = format!("{COPIED}/migrations/3_third.sql");
        project.write(&third, "third");
        project.write("Cargo.lock", &project.lockfile("0.6.0"));
        project.commit();
        fs::remove_file(project.root().join(&third)).expect("remove it");
        project.write("Cargo.lock", &project.lockfile("0.5.0"));

        let refused = |base: &str| {
            let root = project.root();
            let project = Project::of(&root).expect("a workspace").expect("a project");
            project.change(base).expect("a change").refused()
        };
        let back = refused("main").expect("no way back");
        assert!(back.contains("from Bento 0.6.0 on main"), "{back}");
        assert_eq!(project.found(), [vec![], vec!["3_third.sql".to_owned()]]);
        assert_eq!(refused("deployed"), None);
        assert_eq!(project.found_since("deployed"), NONE);
    }
}
