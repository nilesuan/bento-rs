//! Copies the dependencies that one checkout has compiled into another's
//! build folder, so that a new worktree, or a new project, which starts as a
//! copy of Bento's repository, does not compile them again
//! ([ADR 0114](../../docs/adr/0114-give-each-checkout-its-own-build-folder.md)).
//!
//! Each checkout keeps a build folder of its own. In one that two share,
//! Cargo takes what it compiled of the first's code for the second's, and a
//! test passes on code that it never read: Cargo knows a package in a folder
//! of the checkout by its path from the workspace's root, which is the same in
//! both, and compiles it again only when a file of it is newer than the build.
//! So what was compiled from a file of the checkout is not copied. The files
//! of everything else are in one place for both, such as Cargo's home.
//!
//! What was compiled with a package that is not copied, Cargo compiles again:
//! in the other checkout, that package's build is missing, or newer.
//!
//! Two builds of the same files can differ too, by the path of a file that a
//! build script wrote, and rustc refuses to use one where a crate was
//! compiled with the other. So a copy is made only where nothing is compiled
//! yet, and nothing is added to it later.

use std::{
    cmp::Reverse,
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
    /// How many it left out for no reason but that their source is gone.
    pub gone: usize,
    /// How many bytes their files hold.
    pub bytes: u64,
}

/// Copies what the checkout that holds `from` has compiled of its
/// dependencies to the build folder of the one that holds `to`.
///
/// Fails when both are one checkout or build in one folder, while something
/// builds in either, when something is compiled in the other already, and when
/// the first has moved since it was built.
pub fn copy(from: &Path, to: &Path) -> Result<Copied, String> {
    let from = cargo_metadata(from)?;
    let to = cargo_metadata(to)?;
    if from.workspace_root == to.workspace_root {
        return Err(format!(
            "this copies from the checkout that you are in, {}, so name another. If this is the \
             one to fill, run `cargo clean` here, since `cargo xtask` has compiled itself, and \
             then this command in a checkout that is built.",
            from.workspace_root.display()
        ));
    }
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
    let nothing_to_copy = format!(
        "nothing that another checkout can use is compiled in {}: run `cargo build --workspace` \
         in {} first, with Cargo 1.100 or later. A dependency whose source is in the checkout, \
         such as a vendored one, is not copied.",
        compiled.display(),
        from.workspace_root.display()
    );
    if !compiled.is_dir() {
        return Err(nothing_to_copy);
    }
    let _reading = lock(&from.build_directory, File::try_lock_shared)?;
    let first = First::new(&from)?;
    let (mut packages, mut gone) = (0, 0);
    let mut ways = Vec::new();
    for package in folders(&first.compiled)? {
        match usable(&package, &first)? {
            Usable::Ways(to_copy) => {
                packages += 1;
                ways.extend(to_copy);
            }
            Usable::Gone => gone += 1,
            Usable::No => {}
        }
    }
    if ways.is_empty() {
        return Err(nothing_to_copy);
    }

    create_build_folder(&to.build_directory)?;
    let _writing = lock(&to.build_directory, File::try_lock)?;
    let there = to.build_directory.join(COMPILED);
    if there.is_dir() && !entries(&there)?.is_empty() {
        return Err(format!(
            "something is compiled in {} already, and a copy may not fit beside it. This copies \
             from the checkout that you are in, {}, to {}. If that is what you want, run `cargo \
             clean` in {} first.",
            there.display(),
            from.workspace_root.display(),
            to.workspace_root.display(),
            to.workspace_root.display()
        ));
    }

    let renames = renames(&first.names, &there);
    let copying = to.build_directory.join(COPYING);
    // What a run that was stopped left.
    let _ = fs::remove_dir_all(&copying);
    let bytes = ways
        .iter()
        .map(|way| {
            let in_it = way.strip_prefix(&first.compiled);
            let copy = copying.join(in_it.expect("each was found in it"));
            let bytes = copy_folder(way, &copy)?;
            rename_in_notes(&copy, &renames)?;
            Ok(bytes)
        })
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
        packages,
        gone,
        bytes,
    })
}

/// The checkout that is copied from.
struct First {
    /// The folders that another checkout has its own of, without links: the
    /// workspace, its build folder, the repository that holds the workspace, and
    /// Git's folder, which may be outside.
    own: Vec<PathBuf>,
    /// [`COMPILED`] in its build folder, without links.
    compiled: PathBuf,
    /// Each path that Cargo had for `compiled`, which may have links.
    names: BTreeSet<PathBuf>,
    /// How a build script writes the path of a folder in `own`: the real one or
    /// as Cargo gave it, and each as it is or as `{:?}` writes it.
    texts: BTreeSet<String>,
}

impl First {
    fn new(checkout: &Metadata) -> Result<Self, String> {
        let root = real(&checkout.workspace_root);
        let build = real(&checkout.build_directory);
        let compiled = build.join(COMPILED);
        let mut names = BTreeSet::from([compiled.clone()]);
        for package in folders(&compiled)? {
            for way in folders(&package)? {
                // Not there when the script failed, or when the build stopped
                // before it ran.
                let given = way.join("run/root-output");
                if !given.is_file() {
                    continue;
                }
                // Where Cargo had a build script write:
                // `<build folder>/debug/build/<package>/<way>/out`.
                // The script may have removed it, or put a link in its place.
                let given = PathBuf::from(read(&given)?);
                if given.parent().map(real).as_ref() != Some(&way) {
                    return Err(format!(
                        "what is in {} was compiled elsewhere: a build script ran for {}, and \
                         what it told Cargo may lead there. Run `cargo clean` in {}, and build \
                         it again.",
                        compiled.display(),
                        given.display(),
                        root.display()
                    ));
                }
                names.extend(given.ancestors().nth(3).map(Path::to_owned));
            }
        }

        let mut own = repository(&root);
        own.extend([root, build]);
        let texts = names
            .iter()
            .flat_map(|name| name.ancestors())
            .filter(|path| own.contains(&real(path)))
            .chain(own.iter().map(PathBuf::as_path))
            .flat_map(|path| {
                let debug = format!("{path:?}");
                [
                    path.display().to_string(),
                    debug.trim_matches('"').to_owned(),
                ]
            })
            .collect();
        Ok(Self {
            own,
            compiled,
            names,
            texts,
        })
    }

    /// Whether another checkout has its own of `path`.
    ///
    /// It has when the path goes through a folder of this one, also where a
    /// link or a `..` leads out again: in the other, that link may lead
    /// elsewhere. It has not when a build script wrote `path` in the folder
    /// that Cargo gave it, which the copy takes along.
    fn owns(&self, path: &Path) -> bool {
        let is_own = |path: &Path| self.own.iter().any(|folder| path.starts_with(folder));
        let file = real(path);
        if let Ok(inside) = file.strip_prefix(&self.compiled)
            && inside.iter().nth(2) == Some("out".as_ref())
        {
            return false;
        }
        // Where the two are the same, nothing on the way leads elsewhere,
        // unless the file is gone.
        let leads_elsewhere = file != path || !path.exists();
        is_own(&file) || leads_elsewhere && path.ancestors().any(|path| is_own(&real(path)))
    }

    /// Whether a path in `line` is one that another checkout has its own of.
    fn is_named_in(&self, line: &str) -> bool {
        line.match_indices('/').any(|(start, _)| {
            // The line does not say where a path ends, as in
            // `-L <path> -l static=name`, and its last part may be gone. So
            // the longest that is there counts.
            let text = &line[start..];
            let ends = text.match_indices(|end: char| !end.is_alphanumeric());
            ends.map(|(end, _)| end)
                .chain([text.len()])
                .rev()
                .map(|end| Path::new(&text[..end]))
                .find(|path| path.exists())
                .is_some_and(|path| self.owns(path))
        })
    }
}

/// The repository that holds `workspace`, if any, and the folder where Git keeps
/// it, which may be outside. Git itself gives no answer where the files are
/// another user's, and a wrong one where `GIT_DIR` is set.
fn repository(workspace: &Path) -> Vec<PathBuf> {
    let mut folders = workspace.ancestors();
    let Some(repository) = folders.find(|folder| folder.join(".git").exists()) else {
        return Vec::new();
    };
    // In a worktree, it is a file: `gitdir: <main>/.git/worktrees/<name>`. A
    // file there, `commondir`, leads to what all worktrees share: `../..`.
    let git = repository.join(".git");
    let leads_to = fs::read_to_string(&git).unwrap_or_default();
    let git = match leads_to.strip_prefix("gitdir:") {
        Some(path) => repository.join(path.trim()),
        None => git,
    };
    let shared = fs::read_to_string(git.join("commondir")).unwrap_or_default();
    vec![repository.to_owned(), real(&git.join(shared.trim()))]
}

/// What another checkout can use of a package, as if it had compiled that
/// itself.
enum Usable {
    /// The folder of each way that it can use.
    Ways(Vec<PathBuf>),
    /// Nothing, for no reason but that the source is gone.
    Gone,
    /// Nothing.
    No,
}

/// What another checkout can use of `package`, the folder of one package in
/// [`COMPILED`].
///
/// Nothing when a file that the package was compiled from is one that the other
/// has its own of. Rustc and the build scripts tell: each package in a folder
/// of the checkout is, one of the workspace's own or one that stands in for a
/// dependency, by a `[patch]` or a `paths` override, and so is a dependency
/// that looks for a file of the workspace that uses it. `Cargo.lock` does not
/// tell: it never names an override, nor a patch that is gone since the build.
///
/// Nor when a build script wrote where the checkout is, which would lead back
/// to it.
///
/// A way whose source is gone is left out alone. Cargo deletes the source of a
/// version that nothing has used for a month, and leaves what it compiled of
/// it here, beside what it compiled of the version in use. After a month
/// without a build, that is so of nearly every package.
fn usable(package: &Path, first: &First) -> Result<Usable, String> {
    let mut ways = Vec::new();
    let (mut has_sources, mut is_gone) = (false, false);
    for way in folders(package)? {
        if way.join("run").is_dir() {
            // `cargo::rerun-if-changed=<path>`, `cargo::rustc-flags=-L <path>`.
            let told = way.join("run/stdout");
            let leads_back = told.is_file()
                && read(&told)?.lines().any(|line| first.is_named_in(line))
                || holds_one_of(&way.join("out"), &first.texts)?;
            if leads_back {
                return Ok(Usable::No);
            }
        }
        let mut sources = Vec::new();
        for file in dep_info(&way)? {
            for line in read(&file)?.replace("\\ ", " ").lines() {
                if line.starts_with('#') {
                    // `# env-dep:NAME=value`, for each `env!("NAME")`.
                    if first.is_named_in(line) {
                        return Ok(Usable::No);
                    }
                } else if let Some(source) = line.strip_suffix(':') {
                    sources.push(PathBuf::from(source));
                }
            }
        }
        // Cargo has rustc read a package that it knows by its place in the
        // workspace by a path from there. So that package is the checkout's
        // own, also where a link leads elsewhere.
        if sources
            .iter()
            .any(|source| source.is_relative() || first.owns(source))
        {
            return Ok(Usable::No);
        }
        if sources.iter().all(|source| source.exists()) {
            has_sources |= !sources.is_empty();
            ways.push(way);
        } else {
            is_gone = true;
        }
    }
    Ok(match (has_sources, is_gone) {
        (true, _) => Usable::Ways(ways),
        (false, true) => Usable::Gone,
        (false, false) => Usable::No,
    })
}

/// What rustc wrote for `make` of what it compiled in `way`: each file that it
/// read has a line of its own, which ends in a colon, with a `\` before each
/// space.
fn dep_info(way: &Path) -> Result<Vec<PathBuf>, String> {
    let out = way.join("out");
    if way.join("run").is_dir() || !out.is_dir() {
        return Ok(Vec::new());
    }
    let files = entries(&out)?.into_iter().map(|file| file.path());
    Ok(files
        .filter(|file| file.extension() == Some("d".as_ref()))
        .collect())
}

/// Whether `path`, or what is in it at any depth, is a file that holds one of
/// `texts`, or a link, which may lead anywhere. Not when nothing is there.
fn holds_one_of(path: &Path, texts: &BTreeSet<String>) -> Result<bool, String> {
    if path.is_symlink() {
        return Ok(true);
    }
    if path.is_dir() {
        for entry in entries(path)? {
            if holds_one_of(&entry.path(), texts)? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    if !path.exists() {
        return Ok(false);
    }
    let text = read(path)?;
    Ok(texts.iter().any(|path| text.contains(path)))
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

/// What to write for each path in `names`, so that it leads to `there`: as the
/// build scripts write it, and as rustc does, with a `\` before each space. The
/// longest is first, since one can be the end of another: `/code/bento`, which
/// is a link, and `/home/user/code/bento`.
fn renames(names: &BTreeSet<PathBuf>, there: &Path) -> Vec<(String, String)> {
    let mut renames = Vec::new();
    for name in names {
        for space in [" ", "\\ "] {
            let written = |path: &Path| format!("{}/", path.display()).replace(' ', space);
            renames.push((written(name), written(there)));
        }
    }
    renames.sort_by_key(|(name, _)| Reverse(name.len()));
    renames
}

/// `text` after `renames`, none of which changes what another wrote.
fn renamed(text: &str, renames: &[(String, String)]) -> String {
    let Some(((name, there), others)) = renames.split_first() else {
        return text.to_owned();
    };
    let parts = text.split(name.as_str()).map(|part| renamed(part, others));
    parts.collect::<Vec<_>>().join(there)
}

/// Has what rustc and the build scripts noted in `way`, a copy, lead to where
/// the copy will be. Cargo reads there what the scripts told it, and this
/// command reads all of it, to copy on from the copy.
fn rename_in_notes(way: &Path, renames: &[(String, String)]) -> Result<(), String> {
    let run = ["run/root-output", "run/stdout"].map(|note| way.join(note));
    // Not there when the script failed, for one.
    let run = run.into_iter().filter(|note| note.is_file());
    for note in dep_info(way)?.into_iter().chain(run) {
        let text = renamed(&read(&note)?, renames);
        let write = || {
            let changed = fs::metadata(&note)?.modified()?;
            fs::write(&note, text)?;
            File::open(&note)?.set_modified(changed)
        };
        write().map_err(|err| format!("could not write {}: {err}", note.display()))?;
    }
    Ok(())
}

/// What is in `folder`.
fn entries(folder: &Path) -> Result<Vec<DirEntry>, String> {
    fs::read_dir(folder)
        .and_then(Iterator::collect)
        .map_err(|err| format!("could not list {}: {err}", folder.display()))
}

/// The folders in `folder`.
fn folders(folder: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = entries(folder)?.into_iter().map(|entry| entry.path());
    Ok(entries.filter(|path| path.is_dir()).collect())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renames_a_path_that_is_the_end_of_another() {
        // The first is a link to the second, and the copy's own name ends in it
        // too.
        let names = ["/code/a b", "/home/user/code/a b"].map(PathBuf::from);
        let renames = renames(&names.into(), Path::new("/srv/code/a b"));
        let text = "-L/code/a b/x -L/home/user/code/a b/x /home/user/code/a\\ b/x: /code/a b2/x";
        assert_eq!(
            renamed(text, &renames),
            "-L/srv/code/a b/x -L/srv/code/a b/x /srv/code/a\\ b/x: /code/a b2/x"
        );
    }
}
