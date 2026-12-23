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
    collections::BTreeSet,
    fs::{self, DirEntry, File, TryLockError},
    path::{Path, PathBuf},
};

use crate::metadata::{Metadata, cargo_metadata};

/// Where Cargo keeps what it compiles with the dev profile, which `build`,
/// `test`, `clippy` and `run` use, for this machine: in a build folder, a
/// folder for each package, and in that one for each way that it was compiled.
/// It is the layout of Cargo 1.100, which another release may change.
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
        if package.path().is_dir() && is_the_same_elsewhere(&package.path(), &from)? {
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
        .map(|package| copy_folder(&package.path(), &copying.join(package.file_name())))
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
    let root = real(&checkout.workspace_root);
    let build = real(&checkout.build_directory);
    let mut has_sources = false;
    for way in entries(package)? {
        let way = way.path();
        let out = way.join("out");
        if way.join("run").is_dir() {
            if script_leads_back(&way, &root, &build)? {
                return Ok(false);
            }
        } else if out.is_dir() {
            for file in entries(&out)? {
                if file.path().extension() != Some("d".as_ref()) {
                    continue;
                }
                // Rustc writes it for `make`: each file that it read has a
                // line of its own, which ends in a colon, with a `\` before
                // each space. The path of a package in a folder of the
                // checkout starts there.
                let text = read(&file.path())?.replace("\\ ", " ");
                for line in text.lines() {
                    let is_shared = if line.starts_with('#') {
                        // `# env-dep:NAME=value`, for each `env!("NAME")`.
                        !leads_into(line, &root, &build)
                    } else if let Some(source) = line.strip_suffix(':') {
                        has_sources = true;
                        fs::canonicalize(root.join(source))
                            .is_ok_and(|file| !file.starts_with(&root) || file.starts_with(&build))
                    } else {
                        true
                    };
                    if !is_shared {
                        return Ok(false);
                    }
                }
            }
        }
    }
    Ok(has_sources)
}

/// Whether the build script that ran in `way` told Cargo of a file of the
/// checkout at `root`, or wrote where the checkout or `build`, its build
/// folder, is.
fn script_leads_back(way: &Path, root: &Path, build: &Path) -> Result<bool, String> {
    let out = way.join("out");
    let mut places = vec![root.to_owned(), build.to_owned()];
    // Not there when the script failed, or when the build stopped before it ran.
    let given = way.join("run/root-output");
    if given.is_file() {
        // `out`, by the path that Cargo gave the script, which may have links.
        let given = PathBuf::from(read(&given)?);
        if real(&given) != real(&out) {
            // The checkout was elsewhere then: what the script told and wrote
            // of it may lead anywhere.
            return Ok(true);
        }
        let is_a_place = |path: &&Path| [root, build].contains(&real(path).as_path());
        places.extend(given.ancestors().filter(is_a_place).map(Path::to_owned));
        // `cargo::rerun-if-changed=<path>`, `cargo::rustc-flags=-L <path>`.
        let told = read(&way.join("run/stdout"))?;
        if told.lines().any(|line| leads_into(line, root, build)) {
            return Ok(true);
        }
    }
    // As a path is, and as `{:?}` writes it.
    let texts = places.iter().flat_map(|place| {
        let debug = format!("{place:?}");
        [
            place.to_string_lossy().into_owned(),
            debug.trim_matches('"').to_owned(),
        ]
    });
    holds_one_of(&out, &texts.collect())
}

/// Whether a path in `line` leads into `root`, through links and `..` too, but
/// not into `build`.
fn leads_into(line: &str, root: &Path, build: &Path) -> bool {
    line.match_indices('/').any(|(start, _)| {
        // The line does not say where a path ends, as in
        // `-L <path> -l static=name`, and its last part may be gone. So the
        // longest that is there counts.
        let text = &line[start..];
        let ends = text.match_indices(|end: char| !end.is_alphanumeric());
        ends.map(|(end, _)| end)
            .chain([text.len()])
            .rev()
            .find_map(|end| fs::canonicalize(&text[..end]).ok())
            .is_some_and(|path| path.starts_with(root) && !path.starts_with(build))
    })
}

/// Whether a file in `folder`, at any depth, holds one of `texts`, or is a
/// link, which may lead anywhere.
fn holds_one_of(folder: &Path, texts: &BTreeSet<String>) -> Result<bool, String> {
    for entry in entries(folder)? {
        let entry = entry.path();
        let found = if entry.is_symlink() {
            true
        } else if entry.is_dir() {
            holds_one_of(&entry, texts)?
        } else {
            let text = read(&entry)?;
            texts.iter().any(|path| text.contains(path))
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
        let (from, to) = (entry.path(), to.join(entry.file_name()));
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

/// What is in `folder`.
fn entries(folder: &Path) -> Result<Vec<DirEntry>, String> {
    fs::read_dir(folder)
        .and_then(Iterator::collect)
        .map_err(|err| format!("could not list {}: {err}", folder.display()))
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
