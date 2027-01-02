//! What `cargo xtask <command>` runs: the checks of a workspace's
//! architecture, migrations and proofs, and the commands that write a module,
//! a use case or a migration.
//!
//! The workspace is Bento's own repository, or that of a project built on
//! Bento, which takes these checks as a package, as it takes the framework
//! ([ADR 0200](../../docs/adr/0200-give-a-project-the-checks-as-a-package.md)).
//! Its `xtask` is a package of two files: a program whose `main` calls
//! [`main()`], and a test that calls [`architecture::check`] with
//! [`workspace_root`], so that `cargo test` runs the checks too.

// The checks read only the repository's own files, on a developer's machine
// or in CI, and serve no request: a panic here fails the check that ran it,
// and nothing else (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::string_slice)]

pub mod affected;
pub mod agents;
pub mod architecture;
pub mod authorization;
pub mod check;
mod commands;
pub mod dependencies;
mod documents;
pub mod fuzzing;
pub mod generate;
pub mod graphql;
pub mod integrations;
pub mod journeys;
pub mod links;
mod lockfile;
mod metadata;
pub mod migrations;
pub mod new_migration;
pub mod new_module;
pub mod new_use_case;
pub mod prove;
pub mod rename;
mod templates;
pub mod tools;
pub mod upgrade;
pub mod workflows;

pub use commands::main;

use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// The workspace root: the parent of `xtask/`, the folder of the package
/// that runs these checks.
///
/// Cargo names that folder to what `cargo run` and `cargo test` start. The
/// one that the checks were compiled in is no answer. It may be another
/// checkout's: where several share a build folder, Cargo runs the xtask that
/// one of them built for them all. And to a project that takes the checks as
/// a package, it is where Cargo keeps them. So an xtask that Cargo did not
/// start works on the workspace that it is run in.
pub fn workspace_root() -> PathBuf {
    if let Some(package) = std::env::var_os("CARGO_MANIFEST_DIR") {
        let package = PathBuf::from(package);
        return package.parent().unwrap_or(&package).to_path_buf();
    }
    let here = std::env::current_dir().unwrap_or_default();
    here.ancestors()
        .find(|folder| folder.join("xtask/Cargo.toml").is_file())
        .unwrap_or(&here)
        .to_path_buf()
}

/// Cargo, to run in `root`, without what it says of xtask's own package to
/// the command that it runs, which is xtask. A build script may read that,
/// as ring's does: its crate, and all that is built from it, would be built
/// again, and once more by the next `cargo` that someone runs.
pub fn cargo(root: &Path) -> Command {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let mut command = Command::new(cargo);
    command.current_dir(root);
    for (name, _) in std::env::vars_os() {
        let of_the_package = ["CARGO_MANIFEST_", "CARGO_PKG_"]
            .iter()
            .any(|start| name.to_string_lossy().starts_with(start));
        if of_the_package {
            command.env_remove(name);
        }
    }
    command
}

/// Git, to run in `root`, on the repository that `root` is in.
///
/// Git works on the repository and the index that its environment names,
/// wherever it runs, and a hook's names those that the hook is for: with
/// `GIT_DIR` in a linked worktree, and with `GIT_INDEX_FILE` for
/// `git commit -a`. When a hook ran `cargo test`, the tests that make
/// repositories of their own wrote to the developer's. Git's settings may be
/// in the environment too, such as that `root` is safe to read: those stay.
pub fn git_command(root: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(root);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(name);
    }
    command
}

/// A folder of a test's own, made afresh so that nothing else's is touched,
/// and removed when the test ends, even when it fails. Its name is unique
/// among the tests that run at once.
#[cfg(test)]
pub(crate) struct Fixture(pub(crate) PathBuf);

#[cfg(test)]
impl Fixture {
    pub(crate) fn new() -> Self {
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let made = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after 1970")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "xtask-fixture-{}-{nanos}-{made}",
            std::process::id()
        ));
        std::fs::create_dir(&root).expect("a new folder");
        Self(root)
    }

    /// A copy of this workspace as its working tree is, in a repository of
    /// its own, which has no history.
    pub(crate) fn of_workspace() -> Self {
        let (from, copy) = (workspace_root(), Self::new());
        for path in links::files(&from, &mut Vec::new()) {
            let (from, to) = (from.join(&path), copy.0.join(&path));
            if from.is_file() {
                std::fs::create_dir_all(to.parent().expect("a folder")).expect("make the folder");
                std::fs::copy(from, to).expect("copy the file");
            }
        }
        affected::git(&copy.0, &["init", "--quiet"]).expect("a repository");
        copy
    }

    /// What the architecture check says of this copy of the workspace, and not
    /// of the workspace itself, whose own test says that: what was written
    /// into the copy breaks a rule.
    pub(crate) fn new_violations(&self) -> Vec<String> {
        static KNOWN: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        let known =
            KNOWN.get_or_init(|| architecture::check(&workspace_root()).expect("the workspace"));
        let mut found = architecture::check(&self.0).expect("its copy");
        found.retain(|violation| !known.contains(violation));
        found
    }

    /// The text of the file at `path`, relative to the folder.
    pub(crate) fn read(&self, path: impl AsRef<Path>) -> String {
        std::fs::read_to_string(self.0.join(path)).expect("read the file")
    }

    /// Writes `text` to `path`, relative to the folder, with the folders on
    /// its way.
    pub(crate) fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("create the folder");
        std::fs::write(path, text).expect("write the file");
    }
}

#[cfg(test)]
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use super::*;

    /// Whether `command` starts without this variable of its caller's.
    fn removes(command: &Command, name: &str) -> bool {
        let name = OsStr::new(name);
        command.get_envs().any(|set| set == (name, None))
    }

    /// Cargo sets the same variables for a test as for `cargo xtask`.
    #[test]
    fn cargo_is_not_told_of_xtasks_own_package() {
        let command = cargo(&workspace_root());
        for name in [
            "CARGO_MANIFEST_DIR",
            "CARGO_PKG_NAME",
            "CARGO_PKG_VERSION_MAJOR",
        ] {
            assert!(removes(&command, name), "{name}");
        }
        assert!(!removes(&command, "CARGO"), "nor any other");
    }

    #[test]
    fn git_is_told_of_its_settings_but_of_no_repository() {
        let command = git_command(&workspace_root());
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            assert!(removes(&command, name), "{name}");
        }
        for name in ["GIT_CONFIG_COUNT", "GIT_CONFIG_PARAMETERS"] {
            assert!(!removes(&command, name), "{name}");
        }
    }
}
