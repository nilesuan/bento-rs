//! Repository automation, run as `cargo xtask <command>` (see `main.rs`).

pub mod affected;
pub mod agents;
pub mod architecture;
pub mod integrations;
mod metadata;
pub mod migrations;
pub mod rename;

use std::path::{Path, PathBuf};

/// The workspace root: the parent of this crate's directory.
pub fn workspace_root() -> PathBuf {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.parent().unwrap_or(manifest_dir).to_path_buf()
}
