//! A change, and what CI makes of it.

use std::path::{Path, PathBuf};

use super::{MAIN, Missing, Options, ci::Ci, line::quoted};
use crate::{
    affected::{self, Affected, Package, git},
    integrations::{self, Selection},
    metadata::cargo_metadata,
};

pub(super) struct Change<'a> {
    pub root: &'a Path,
    /// The branch that it is compared with, if that is there.
    pub base: Option<&'a str>,
    /// The commit where it left that branch, or why that is not known.
    pub fork: Result<String, Missing>,
    /// Whether everything is checked, whatever changed.
    pub all: bool,
    /// The files that differ from the base.
    pub files: Vec<PathBuf>,
    /// The packages of the workspace.
    pub packages: Vec<Package>,
    /// The packages that it can affect, and which of its jobs CI has for it.
    pub affected: Affected,
    pub integrations: Selection,
    /// Whether CI checks every package of it, whatever it affects.
    pub ci_checks_all: bool,
    pub ci: Ci,
    /// Whether this is Bento's own repository, and not a project's.
    pub own: bool,
    /// The folder for what a check needs written.
    pub scratch: PathBuf,
}

impl<'a> Change<'a> {
    pub fn new(root: &'a Path, options: &Options<'a>) -> Result<Self, String> {
        let asked = options.base.unwrap_or(MAIN);
        let commit = format!("{asked}^{{commit}}");
        let there = git(root, &["rev-parse", "--verify", "--quiet", &commit]).is_ok();
        // It is missing in a project that was just made.
        let base = there.then_some(asked);
        if base.is_none() && options.base.is_some() {
            return Err(format!(
                "git knows no `{asked}` to compare with. Pass --base <ref>, the branch that \
                 releases are built from, or --all."
            ));
        }
        let all = options.all || base.is_none();
        let fork = fork(root, base);
        if let (false, Err(missing)) = (all, &fork) {
            return Err(format!(
                "{}, so what changed since is not known. Get it with `{}`, or check everything \
                 with --all.",
                missing.why,
                missing.takes.as_deref().unwrap_or_default()
            ));
        }

        let metadata = cargo_metadata(root)?;
        let packages = affected::packages_of(&metadata);
        let ci = Ci::read(root);
        let mut change = Self {
            root,
            base,
            fork,
            all,
            files: Vec::new(),
            affected: Affected::all(&packages),
            integrations: Selection::everywhere(),
            // A project's has nothing to ask.
            ci_checks_all: !ci.jobs.is_empty() && !ci.asks_xtask(),
            ci,
            own: crate::rename::is_the_original(root),
            scratch: metadata.target_directory.join("check"),
            packages,
        };
        let Some(base) = base.filter(|_| !all) else {
            let held = integrations::held_by(root, &change.packages)?;
            let held = |name: &&str| held.values().any(|held| held.contains(name));
            change.integrations.names.retain(held);
            return Ok(change);
        };

        change.files = affected::changed_files(root, base)?;
        change.integrations = integrations::called_for(root, &change.packages, &change.files)?;
        change.ci_checks_all |= change.files.iter().any(|file| change.ci.distrusts(file));
        let asked = affected::affected(&change.packages, &change.files);
        change.affected = if change.ci_checks_all {
            // The jobs that CI then starts, for the packages that it concerns.
            Affected {
                everything: asked.everything,
                packages: asked.packages,
                ..change.affected
            }
        } else {
            asked
        };
        Ok(change)
    }

    /// Whether the change affects any package: CI skips most jobs otherwise.
    pub fn any(&self) -> Option<()> {
        (!self.affected.packages.is_empty()).then_some(())
    }

    /// Whether CI checks packages that are not checked here, since the change
    /// does not affect them.
    pub fn is_checked_more_by_ci(&self) -> bool {
        self.ci_checks_all && !self.affected.everything
    }

    /// Whether the change touches the file, or a file of the folder, at
    /// `path`.
    pub fn touches(&self, path: &str) -> bool {
        self.files.iter().any(|file| file.starts_with(path))
    }

    /// The affected packages in a command that is shown: by name, or as
    /// [`affected`] gives them, where there are too many to read.
    pub fn packages_shown(&self) -> String {
        if self.affected.everything || self.affected.packages.len() <= 3 {
            return self.affected.cargo_args().join(" ");
        }
        match self.base.filter(|base| *base != MAIN) {
            Some(base) => format!("$(cargo xtask affected --base {})", quoted(base)),
            None => "$(cargo xtask affected)".to_owned(),
        }
    }

    /// Whether CI runs a command that starts with `words`.
    pub fn ci_runs(&self, words: &str) -> bool {
        self.ci.commands().any(|command| command.starts_with(words))
    }

    /// What differs from the last commit, which CI does not see.
    pub fn uncommitted(&self) -> Vec<PathBuf> {
        affected::changed_files(self.root, "HEAD").unwrap_or_default()
    }
}

/// The commit where what is checked out left `base`.
fn fork(root: &Path, base: Option<&str>) -> Result<String, Missing> {
    let Some(base) = base else {
        return Err(Missing::here(
            format!("there is no {MAIN} here"),
            "git fetch origin main:refs/remotes/origin/main, or --base <the branch that releases \
             are built from>",
        ));
    };
    match git(root, &["merge-base", base, "HEAD"]) {
        Ok(fork) => Ok(fork.trim().to_owned()),
        Err(_) => Err(Missing::here(
            format!("this clone lacks the commit where the change left {base}"),
            "git fetch --unshallow",
        )),
    }
}
