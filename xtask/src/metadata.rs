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
    #[serde(default)]
    pub version: String,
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
    /// Its folder, where the manifest names it by one.
    #[serde(default)]
    pub path: Option<PathBuf>,
}

impl Metadata {
    /// The folder of the package `name`, in the workspace or outside it, or
    /// `None` where no package of the workspace depends on one of that name.
    ///
    /// Only for a package that comes from elsewhere, as Bento's do to a
    /// project by `git`, does it ask Cargo where it keeps every package,
    /// which fetches those that are not there yet.
    pub(crate) fn folder_of(&self, name: &str) -> Result<Option<PathBuf>, String> {
        if let Some(member) = folder(&self.packages, name) {
            return Ok(Some(member));
        }
        let mut named = self
            .packages
            .iter()
            .flat_map(|package| &package.dependencies)
            .filter(|dependency| dependency.name == name)
            .peekable();
        if named.peek().is_none() {
            return Ok(None);
        }
        if let Some(path) = named.find_map(|dependency| dependency.path.clone()) {
            return Ok(Some(path));
        }
        self.folder_in_use(name)
    }

    /// The folder of the package `name`, of all that the workspace is built
    /// from, wherever Cargo keeps it. It fetches those that are not there yet.
    pub(crate) fn folder_in_use(&self, name: &str) -> Result<Option<PathBuf>, String> {
        // Without those of other platforms, which a build here never needs.
        let every = metadata(&self.workspace_root, &["--filter-platform", "host-tuple"])?;
        Ok(folder(&every.packages, name))
    }
}

/// The folder of the package `name`, if it is one of `packages`.
fn folder(packages: &[Package], name: &str) -> Option<PathBuf> {
    let package = packages.iter().find(|package| package.name == name)?;
    package.manifest_path.parent().map(Path::to_path_buf)
}

/// What Cargo says of the workspace at `root`, and of its own packages alone.
pub(crate) fn cargo_metadata(root: &Path) -> Result<Metadata, String> {
    metadata(root, &["--no-deps"])
}

fn metadata(root: &Path, options: &[&str]) -> Result<Metadata, String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let output = Command::new(&cargo)
        .args(["metadata", "--format-version", "1"])
        .args(options)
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
