//! Copies the dependencies that one checkout has compiled into another's
//! build folder, so that a new worktree, or a second project made from the
//! template, does not compile them again
//! ([ADR 0114](../../docs/adr/0114-give-each-checkout-its-own-build-folder.md)).
//!
//! Each checkout keeps a build folder of its own. In one that two share,
//! Cargo takes what it compiled of the first's code for the second's, and a
//! test passes on code that it never read: Cargo knows a package in a folder
//! of the checkout by its path from the workspace's root, which is the same in
//! both, and compiles it again only when a file of it is newer than the build.
//! So what was compiled from a file of the checkout is not copied. Everything
//! else, Cargo knows by its full path, where both find the same files.
//!
//! What was compiled with a package that is not copied, Cargo compiles again:
//! in the other checkout, that package's build is missing, or newer.
//!
//! Two builds of the same files can differ too, by the path of a file that a
//! build script wrote, and rustc refuses to use one where a crate was
//! compiled with the other. So a copy is made only where nothing is compiled
//! yet, and nothing is added to it later.

use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
};

use crate::metadata::{Metadata, cargo_metadata};

/// Where Cargo keeps what it compiles with the dev profile, which `build`,
/// `test`, `clippy` and `run` use: in a build folder, a folder for each
/// package, and in that one for each way that it was compiled. It is the
/// layout of Cargo 1.100, which another release may change.
const COMPILED: &str = "debug/build";

/// The file that Cargo locks while it builds there.
const LOCK: &str = "debug/.cargo-build-lock";

/// Where the copy is made, before it moves to its place whole: Cargo then
/// never finds half of it, even after a run that was stopped.
const COPYING: &str = "debug/copying";

/// What [`copy`] copied.
#[derive(Debug, PartialEq, Eq)]
pub struct Copied {
    /// The build folder that it copied to.
    pub to: PathBuf,
    /// How many packages it copied.
    pub packages: usize,
    /// How many bytes their files hold.
    pub bytes: u64,
}

/// Copies what the checkout that holds `from` has compiled of its
/// dependencies to the build folder of the one that holds `to`.
///
/// Fails when both build in one folder, while something builds in either, and
/// when something is compiled in the other already.
pub fn copy(from: &Path, to: &Path) -> Result<Copied, String> {
    let from = cargo_metadata(from)?;
    let to = cargo_metadata(to)?;
    if real(&from.build_directory) == real(&to.build_directory) {
        return Err(format!(
            "{} and {} build in one folder, {}, where Cargo takes what it compiled of one's \
             code for the other's, and a test can pass on code that it never read. Give each \
             its own: unset CARGO_TARGET_DIR, and `target-dir` and `build-dir` in Cargo's \
             configuration files.",
            from.workspace_root.display(),
            to.workspace_root.display(),
            from.build_directory.display()
        ));
    }

    let compiled = from.build_directory.join(COMPILED);
    let nothing_compiled = format!(
        "nothing that another checkout can use is compiled in {}: run `cargo build --workspace` \
         in {} first, with Cargo 1.100 or later",
        compiled.display(),
        from.workspace_root.display()
    );
    if !compiled.is_dir() {
        return Err(nothing_compiled);
    }
    let _reading = lock(&from.build_directory, File::try_lock_shared)?;
    let mut packages = Vec::new();
    for package in entries(&compiled)? {
        let folder = compiled.join(&package);
        if folder.is_dir() && is_the_same_elsewhere(&folder, &from)? {
            packages.push(package);
        }
    }
    if packages.is_empty() {
        return Err(nothing_compiled);
    }

    create_build_folder(&to.build_directory)?;
    let _writing = lock(&to.build_directory, File::try_lock)?;
    let there = to.build_directory.join(COMPILED);
    if there.is_dir() && !entries(&there)?.is_empty() {
        return Err(format!(
            "something is compiled in {} already, and a copy from {} may not fit beside it: run \
             `cargo clean` in {} first",
            there.display(),
            from.workspace_root.display(),
            to.workspace_root.display()
        ));
    }

    let copying = to.build_directory.join(COPYING);
    // What a run that was stopped left.
    let _ = fs::remove_dir_all(&copying);
    let bytes = packages
        .iter()
        .map(|package| copy_folder(&compiled.join(package), &copying.join(package)))
        .sum::<Result<u64, String>>()
        .and_then(|bytes| {
            fs::rename(&copying, &there)
                .map(|()| bytes)
                .map_err(|err| format!("could not move the copy to {}: {err}", there.display()))
        })
        .inspect_err(|_| {
            let _ = fs::remove_dir_all(&copying);
        })?;
    Ok(Copied {
        to: to.build_directory,
        packages: packages.len(),
        bytes,
    })
}

/// Whether another checkout can use what is in `package`, the folder of one
/// package in [`COMPILED`], as if it had compiled that itself.
///
/// It can't when the package was compiled from a file of `checkout`. Rustc and
/// the build scripts tell: each package in a folder of the checkout is, one of
/// the workspace's own or one that stands in for a dependency, by a `[patch]`
/// or a `paths` override, and so is a dependency that looks for a file of the
/// workspace that uses it. `Cargo.lock` does not tell: it never names an
/// override, nor a patch that is gone since the build.
///
/// Nor when a build script wrote where the checkout is, which would lead back
/// to it.
fn is_the_same_elsewhere(package: &Path, checkout: &Metadata) -> Result<bool, String> {
    let is_of_the_checkout = |file: &str| {
        let file = Path::new(file);
        file.starts_with(&checkout.workspace_root) && !file.starts_with(&checkout.build_directory)
    };
    let mut has_sources = false;
    for way in entries(package)? {
        let way = package.join(way);
        let (run, out) = (way.join("run"), way.join("out"));
        if run.is_dir() {
            // What the script told Cargo: `cargo::rerun-if-changed=<path>`, or
            // `cargo::rustc-link-search=native=<path>`. There is no such file
            // when it failed, or when the build stopped before it ran.
            let told = run.join("stdout");
            let told = if told.is_file() {
                read(&told)?
            } else {
                String::new()
            };
            if told.split(['=', '\n']).any(is_of_the_checkout)
                || names_the_checkout(&out, checkout)?
            {
                return Ok(false);
            }
        } else if out.is_dir() {
            for file in entries(&out)?.iter().filter(|name| name.ends_with(".d")) {
                // Rustc writes it for `make`: each file that it read has a
                // line of its own, which ends in a colon, with a `\` before
                // each space. Cargo has it name a package in a folder of the
                // checkout from there.
                let text = read(&out.join(file))?.replace("\\ ", " ");
                let lines = text.lines().filter(|line| !line.starts_with('#'));
                for source in lines.filter_map(|line| line.strip_suffix(':')) {
                    if Path::new(source).is_relative() || is_of_the_checkout(source) {
                        return Ok(false);
                    }
                    has_sources = true;
                }
            }
        }
    }
    Ok(has_sources)
}

/// Whether what a build script wrote to `folder`, at any depth, holds the path
/// of `checkout` or of its build folder, or a link, which may lead there.
fn names_the_checkout(folder: &Path, checkout: &Metadata) -> Result<bool, String> {
    let paths = [&checkout.workspace_root, &checkout.build_directory];
    for entry in entries(folder)? {
        let entry = folder.join(entry);
        let found = if entry.is_symlink() {
            true
        } else if entry.is_dir() {
            names_the_checkout(&entry, checkout)?
        } else {
            let text = read(&entry)?;
            paths
                .iter()
                .any(|path| text.contains(&*path.to_string_lossy()))
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Copies the folder `from` to `to`, and returns how many bytes its files
/// hold. Each file keeps the time that it was last changed: Cargo compiles
/// again what is older than what it was built from.
fn copy_folder(from: &Path, to: &Path) -> Result<u64, String> {
    fs::create_dir_all(to).map_err(|err| format!("could not create {}: {err}", to.display()))?;
    let mut bytes = 0;
    for entry in entries(from)? {
        let (from, to) = (from.join(&entry), to.join(&entry));
        if from.is_dir() {
            bytes += copy_folder(&from, &to)?;
            continue;
        }
        let copy = || {
            let changed = fs::metadata(&from)?.modified()?;
            let bytes = fs::copy(&from, &to)?;
            File::open(&to)?.set_modified(changed)?;
            Ok(bytes)
        };
        bytes += copy().map_err(|err: std::io::Error| {
            format!(
                "could not copy {} to {}: {err}",
                from.display(),
                to.display()
            )
        })?;
    }
    Ok(bytes)
}

/// The names of what is in `folder`.
fn entries(folder: &Path) -> Result<Vec<String>, String> {
    let error = |err| format!("could not list {}: {err}", folder.display());
    fs::read_dir(folder)
        .map_err(error)?
        .map(|entry| {
            let name = entry.map_err(error)?.file_name();
            name.into_string()
                .map_err(|name| format!("{} in {} is not UTF-8", name.display(), folder.display()))
        })
        .collect()
}

/// The text of `file`, which need not be UTF-8.
fn read(file: &Path) -> Result<String, String> {
    fs::read(file)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|err| format!("could not read {}: {err}", file.display()))
}

/// `path` without the links on its way, or as it is while nothing is there.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// Creates `build`, a build folder, unless it is there, with the tag that
/// Cargo gives one, which says to leave it out of backups
/// (<https://bford.info/cachedir/>), and the folder of the dev profile.
fn create_build_folder(build: &Path) -> Result<(), String> {
    let create = || {
        if !build.exists() {
            fs::create_dir_all(build)?;
            fs::write(
                build.join("CACHEDIR.TAG"),
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )?;
        }
        fs::create_dir_all(build.join("debug"))
    };
    create().map_err(|err: std::io::Error| format!("could not create {}: {err}", build.display()))
}

/// Takes Cargo's lock on `build`, a build folder, until the file is dropped,
/// or fails if a build there has it.
fn lock(build: &Path, take: fn(&File) -> Result<(), TryLockError>) -> Result<File, String> {
    let path = build.join(LOCK);
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|err| format!("could not open {}: {err}", path.display()))?;
    match take(&file) {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(format!(
            "something builds in {}: run this again when it is done",
            build.display()
        )),
        Err(TryLockError::Error(err)) => Err(format!("could not lock {}: {err}", path.display())),
    }
}
