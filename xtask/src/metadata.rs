//! The workspace's packages, their dependencies and where they are built, as
//! `cargo metadata` describes them: what [`crate::architecture`] checks,
//! [`crate::affected`] follows and [`crate::dependencies`] copies between.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
pub(crate) struct Metadata {
    pub workspace_root: PathBuf,
    pub target_directory: PathBuf,
    /// Where Cargo keeps what it compiles on the way to what it leaves in
    /// `target_directory`: the same folder, unless `build.build-dir` names
    /// another.
    pub build_directory: PathBuf,
    pub packages: Vec<Package>,
    /// The root manifest's `[workspace.metadata]`.
    #[serde(default)]
    pub metadata: Value,
}

#[derive(Deserialize)]
pub(crate) struct Package {
    pub name: String,
    pub manifest_path: PathBuf,
    pub dependencies: Vec<Dependency>,
    #[serde(default)]
    pub targets: Vec<Target>,
    /// Its manifest's `[package.metadata]`.
    #[serde(default)]
    pub metadata: Value,
}

/// What a package builds: its library, a binary, a test, a benchmark, an
/// example or its build script.
#[derive(Deserialize)]
pub(crate) struct Target {
    /// `lib`, `bin`, `test`, `bench`, `example`, `custom-build`, and so on.
    pub kind: Vec<String>,
    /// The file its modules start from.
    pub src_path: PathBuf,
}

#[derive(Deserialize)]
pub(crate) struct Dependency {
    /// The package name, even when the dependency is renamed.
    pub name: String,
    /// `None` for normal dependencies, `"dev"` or `"build"` otherwise.
    pub kind: Option<String>,
}

pub(crate) fn cargo_metadata(root: &Path) -> Result<Metadata, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let output = Command::new(&cargo)
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(root)
        .output()
        .map_err(|err| {
            format!(
                "could not run `{} metadata` in {}: {err}",
                Path::new(&cargo).display(),
                root.display()
            )
        })?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("could not parse cargo metadata: {err}"))
}
