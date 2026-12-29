//! The lockfile of a project, which starts from Bento's: each crate that both
//! use has the version that Bento was tested with.

use std::{fs, path::Path};

use crate::release::Release;

pub const LOCKFILE: &str = "Cargo.lock";

/// Writes the lockfile of the project in `folder`, whose other files are
/// there.
pub fn write(release: &Release, folder: &Path) -> Result<(), String> {
    let path = folder.join(LOCKFILE);
    fs::write(&path, release.read(LOCKFILE)?)
        .map_err(|err| format!("could not write {}: {err}", path.display()))?;
    // Cargo keeps every version that it finds there and the project needs,
    // drops the rest, and adds where Bento's own packages come from.
    let locked = checks::cargo(folder)
        .args(["update", "--workspace", "--quiet"])
        .status()
        .map_err(|err| format!("could not run cargo: {err}"))?;
    if locked.success() {
        Ok(())
    } else {
        Err("cargo could not lock the project's dependencies, and says why above".to_owned())
    }
}
