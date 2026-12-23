//! Repository automation, run as `cargo xtask <command>` (see `main.rs`).

// xtask reads only the repository's own files, on a developer's machine
// or in CI, and serves no request: a panic here fails the check that
// ran it, and nothing else (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::string_slice)]

pub mod affected;
pub mod agents;
pub mod architecture;
pub mod authorization;
pub mod dependencies;
pub mod fuzzing;
pub mod integrations;
pub mod links;
mod metadata;
pub mod migrations;
pub mod new_migration;
pub mod prove;
pub mod rename;
pub mod workflows;

use std::path::{Path, PathBuf};

/// The workspace root: the parent of this crate's directory.
pub fn workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.parent().unwrap_or(manifest_dir).to_path_buf()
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
