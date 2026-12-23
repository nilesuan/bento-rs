//! Copies the dependencies that one checkout has compiled into another's
//! build folder, so that a new worktree, or a second project made from the
//! template, does not compile them again
//! ([ADR 0114](../../docs/adr/0114-give-each-checkout-its-own-build-folder.md)).
//!
//! Each checkout keeps a build folder of its own. In one that two share,
//! Cargo takes what it compiled of the first's code for the second's, and a
//! test passes on code that it never read: Cargo names the workspace's own
//! crates alike in every checkout, and compiles one again only when a file of
//! it is newer than the build. So a package is copied only when its code is
//! the same in both: a registry or git serves it, and everything that it
//! depends on.
//!
//! Two builds of the same code can differ too, by the path of a file that a
//! build script wrote, and rustc refuses to use one where a crate was
//! compiled with the other. So nothing is copied beside a dependency that the
//! other checkout compiled itself.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::metadata::cargo_metadata;

/// Where Cargo keeps what it compiles with the dev profile, which `build`,
/// `test`, `clippy` and `run` use: in a build folder, a folder for each
/// package, and in that one for each way that it was compiled. It is the
/// layout of Cargo 1.100, which another release may change.
const COMPILED: &str = "debug/build";

/// The file that Cargo locks while it builds there.
const LOCK: &str = "debug/.cargo-build-lock";

/// Where a copy is made, before it moves to its place whole: Cargo then
/// never finds half of one, even after a run that was stopped.
const COPYING: &str = "debug/copying";

/// What [`copy`] copied.
#[derive(Debug, PartialEq, Eq)]
pub struct Copied {
    /// The build folder that it copied to.
    pub to: PathBuf,
    /// How many packages it copied something of.
    pub packages: usize,
    /// How many bytes their files hold.
    pub bytes: u64,
}

/// Copies what the checkout that holds `from` has compiled of its
/// dependencies to the build folder of the one that holds `to`, but what an
/// earlier copy put there.
///
/// Fails when both build in one folder, while something builds in either, and
/// when the other compiled one of the dependencies itself.
pub fn copy(from: &Path, to: &Path) -> Result<Copied, String> {
    let from = Checkout::read(from)?;
    let to = Checkout::read(to)?;
    if real(&from.build) == real(&to.build) {
        return Err(format!(
            "{} and {} build in one folder, {}, where Cargo takes what it compiled of one's \
             code for the other's, and a test can pass on code that it never read. Give each \
             its own: unset CARGO_TARGET_DIR, and `target-dir` and `build-dir` in Cargo's \
             configuration files.",
            from.root.display(),
            to.root.display(),
            from.build.display()
        ));
    }

    let compiled = from.build.join(COMPILED);
    let packages: Vec<&String> = from
        .same_everywhere
        .intersection(&to.same_everywhere)
        .filter(|name| compiled.join(name).is_dir())
        .collect();
    if packages.is_empty() {
        return Err(format!(
            "no dependency of {} is compiled in {}: run `cargo build --workspace` in {} first, \
             with Cargo 1.100 or later",
            to.root.display(),
            compiled.display(),
            from.root.display()
        ));
    }

    let _reading = lock(&from.build, File::try_lock_shared)?;
    create_build_folder(&to.build)?;
    let _writing = lock(&to.build, File::try_lock)?;
    let copying = to.build.join(COPYING);
    // What a run that was stopped left.
    let _ = fs::remove_dir_all(&copying);

    let there = to.build.join(COMPILED);
    let compared = compare(&packages, &compiled, &there).map_err(|err| {
        let (from, to) = (compiled.display(), there.display());
        format!("could not compare {from} with {to}: {err}")
    })?;
    if let Some(example) = compared.compiled_by_both.first()
        && !compared.missing.is_empty()
    {
        return Err(format!(
            "{to} compiled dependencies itself that {from} compiled too: {count}, such as \
             {example}. What {from} compiled with its own may not fit those. Run `cargo clean` in \
             {to} first, to copy every dependency, or build there without a copy.",
            count = compared.compiled_by_both.len(),
            from = from.root.display(),
            to = to.root.display()
        ));
    }

    let mut copied = Copied {
        to: to.build,
        packages: compared.missing.len(),
        bytes: 0,
    };
    for (package, folders) in compared.missing {
        for folder in folders {
            let path = Path::new(package).join(folder);
            copied.bytes += copy_folder(&compiled.join(&path), &there.join(&path), &copying)
                .map_err(|err| {
                    let _ = fs::remove_dir_all(&copying);
                    format!("could not copy {package} to {}: {err}", there.display())
                })?;
        }
    }
    Ok(copied)
}

/// A checkout, and where it builds.
struct Checkout {
    root: PathBuf,
    /// `target`, unless a setting of Cargo's names another folder.
    build: PathBuf,
    /// The packages of its `Cargo.lock` that [`same_everywhere`] names.
    same_everywhere: BTreeSet<String>,
}

impl Checkout {
    /// The checkout that holds `dir`.
    fn read(dir: &Path) -> Result<Self, String> {
        let metadata = cargo_metadata(dir)?;
        let lockfile = metadata.workspace_root.join("Cargo.lock");
        let text = fs::read_to_string(&lockfile)
            .map_err(|err| format!("could not read {}: {err}", lockfile.display()))?;
        Ok(Self {
            root: metadata.workspace_root,
            build: metadata.build_directory,
            same_everywhere: same_everywhere(&text),
        })
    }
}

/// The names of the packages in `lockfile`, a `Cargo.lock`, whose code is the
/// same in every checkout: a registry or git serves them, and everything that
/// they depend on.
///
/// The others are in a folder, as the workspace's own are, or are built with
/// one that is, as a `[patch]` can make them. Where several packages share a
/// name, one of them in a folder is enough to leave the name out.
fn same_everywhere(lockfile: &str) -> BTreeSet<String> {
    let packages = packages(lockfile);
    let mut in_a_folder: BTreeSet<&str> = packages
        .iter()
        .filter(|package| !package.fetched)
        .map(|package| package.name)
        .collect();
    loop {
        let before = in_a_folder.len();
        for package in &packages {
            if package
                .dependencies
                .iter()
                .any(|name| in_a_folder.contains(name))
            {
                in_a_folder.insert(package.name);
            }
        }
        if in_a_folder.len() == before {
            break;
        }
    }
    packages
        .iter()
        .map(|package| package.name)
        .filter(|name| !in_a_folder.contains(name))
        .map(str::to_owned)
        .collect()
}

/// A package of a `Cargo.lock`.
struct Package<'a> {
    name: &'a str,
    /// Whether a registry or git serves it. One in a folder has no `source`.
    fetched: bool,
    /// The names of the packages that it is built with.
    dependencies: Vec<&'a str>,
}

/// Reads the packages of `lockfile`, where Cargo writes each value on a line
/// of its own, a package's name first.
fn packages(lockfile: &str) -> Vec<Package<'_>> {
    let mut packages: Vec<Package<'_>> = Vec::new();
    // `[[patch.unused]]` lists packages too, but ones that nothing uses.
    let mut listed = false;
    for line in lockfile.lines() {
        if line.starts_with('[') {
            listed = line == "[[package]]";
        } else if !listed {
            continue;
        } else if let Some(name) = line.strip_prefix("name = ") {
            packages.push(Package {
                name: name.trim_matches('"'),
                fetched: false,
                dependencies: Vec::new(),
            });
        } else if let Some(package) = packages.last_mut() {
            if line.starts_with("source = ") {
                package.fetched = true;
            } else if let Some(dependency) = line.strip_prefix(" \"") {
                // `"name",`, or `"name version",` where several share it.
                let name = dependency.split(['"', ' ']).next();
                package.dependencies.extend(name);
            }
        }
    }
    packages
}

/// `path` without the links on its way, or as it is while nothing is there.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// Creates `build`, a build folder, unless it is there, with the tag that
/// Cargo gives one, which says to leave it out of backups
/// (<https://bford.info/cachedir/>), and the folder of what is compiled.
fn create_build_folder(build: &Path) -> Result<(), String> {
    let create = || {
        if !build.exists() {
            fs::create_dir_all(build)?;
            fs::write(
                build.join("CACHEDIR.TAG"),
                "Signature: 8a477f597d28d172789f06886806bc55\n",
            )?;
        }
        fs::create_dir_all(build.join(COMPILED))
    };
    create().map_err(|err| format!("could not create {}: {err}", build.display()))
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

/// What one checkout has compiled of some packages, beside what another has.
struct Compared<'a> {
    /// What only the first has, by package: the names of its folders.
    missing: BTreeMap<&'a str, Vec<OsString>>,
    /// The packages that each compiled for itself in the same way, so that
    /// their files were written at other times. A copy keeps the times.
    compiled_by_both: BTreeSet<&'a str>,
}

/// Compares what `from` and `to`, two checkouts' [`COMPILED`], hold of
/// `packages`.
fn compare<'a>(packages: &[&'a String], from: &Path, to: &Path) -> io::Result<Compared<'a>> {
    let mut compared = Compared {
        missing: BTreeMap::new(),
        compiled_by_both: BTreeSet::new(),
    };
    for &package in packages {
        for folder in fs::read_dir(from.join(package))? {
            let folder = folder?.file_name();
            let path = Path::new(package).join(&folder);
            if !to.join(&path).exists() {
                compared.missing.entry(package).or_default().push(folder);
            } else if contents(&from.join(&path))? != contents(&to.join(&path))? {
                compared.compiled_by_both.insert(package);
            }
        }
    }
    Ok(compared)
}

/// What `folder` holds, at any depth, by its path from there: for a file, the
/// time that it was last changed.
fn contents(folder: &Path) -> io::Result<BTreeMap<PathBuf, Option<SystemTime>>> {
    let mut contents = BTreeMap::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(parent) = folders.pop() {
        for entry in fs::read_dir(folder.join(&parent))? {
            let path = parent.join(entry?.file_name());
            let metadata = fs::metadata(folder.join(&path))?;
            let changed = if metadata.is_dir() {
                folders.push(path.clone());
                None
            } else {
                Some(metadata.modified()?)
            };
            contents.insert(path, changed);
        }
    }
    Ok(contents)
}

/// Copies the folder `from` to `to`, by way of `copying`, and returns how many
/// bytes its files hold. Each file keeps the time that it was last changed:
/// Cargo compiles again what is older than what it was built from.
fn copy_folder(from: &Path, to: &Path, copying: &Path) -> io::Result<u64> {
    fs::create_dir_all(copying)?;
    let mut bytes = 0;
    // A folder comes before what it holds.
    for (path, changed) in contents(from)? {
        let copy = copying.join(&path);
        let Some(changed) = changed else {
            fs::create_dir(copy)?;
            continue;
        };
        bytes += fs::copy(from.join(path), &copy)?;
        File::open(copy)?.set_modified(changed)?;
    }
    if let Some(package) = to.parent() {
        fs::create_dir_all(package)?;
    }
    fs::rename(copying, to)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::same_everywhere;

    /// A `Cargo.lock` as Cargo writes it: `app` is the workspace's own, and
    /// `patched` in a folder too, by a `[patch]` of the one from the registry
    /// that `uses-it` depends on.
    const LOCKFILE: &str = r#"# This file is automatically @generated by Cargo.
# It is not intended for manual editing.
version = 4

[[package]]
name = "above-that"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
dependencies = [
 "from-git",
 "uses-it",
]

[[package]]
name = "app"
version = "0.1.0"
dependencies = [
 "above-that",
 "from-git",
 "twice 1.0.0",
 "twice 2.0.0",
]

[[package]]
name = "from-git"
version = "0.3.0"
source = "git+https://example.com/from-git?tag=v0.3.0#0123456789abcdef0123456789abcdef01234567"

[[package]]
name = "from-registry"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
dependencies = [
 "from-git",
]

[[package]]
name = "patched"
version = "1.0.0"

[[package]]
name = "twice"
version = "1.0.0"

[[package]]
name = "twice"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"

[[package]]
name = "uses-it"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
dependencies = [
 "patched",
]

[[package]]
name = "uses-one-of-two"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
dependencies = [
 "twice 1.0.0",
]

[[patch.unused]]
name = "from-registry"
version = "2.0.0"
"#;

    #[test]
    fn only_what_is_fetched_with_all_it_depends_on_is_the_same_everywhere() {
        let expected = ["from-git", "from-registry"].map(str::to_owned);
        assert_eq!(same_everywhere(LOCKFILE), expected.into());
    }

    #[test]
    fn reads_a_lock_file_with_the_line_breaks_of_windows() {
        let lockfile = LOCKFILE.replace('\n', "\r\n");
        assert_eq!(same_everywhere(&lockfile), same_everywhere(LOCKFILE));
    }
}
