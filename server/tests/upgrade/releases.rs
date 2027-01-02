//! The two builds of the program: the last release, and this version.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

/// Which release to start from, instead of the last one: its tag, such as
/// `v0.4.0`.
const FROM: &str = "UPGRADE_FROM";

/// What the upgrade from one release asks of a deployment beside what every
/// upgrade does.
struct Asks {
    /// The tag of that release.
    from: &'static str,
    /// What this version has in its environment as long as that release runs,
    /// or may run again.
    beside: Settings,
    /// What this version is told to do once that is over, before each of its
    /// processes starts again without `beside`, and after.
    then: &'static [&'static str],
}

type Settings = &'static [(&'static str, &'static str)];

/// Most releases ask for nothing. A change that adds to this list asks every
/// deployment for the same, so it goes in the changelog, as a Required
/// action, and in `framework/UPGRADE.md` for a project.
const ASKS: &[Asks] = &[Asks {
    from: "v0.4.0",
    beside: &[("APP_ENCRYPTION", "both")],
    then: &["keys", "rotate", "--all"],
}];

fn asks() -> Option<&'static Asks> {
    let last = last_release()?;
    ASKS.iter().find(|asks| asks.from == last.name)
}

/// A build of the program.
#[derive(Debug, Clone)]
pub struct Release {
    /// How a failure names it.
    pub name: String,
    pub program: PathBuf,
    /// What it has in its environment beside what every build does.
    pub settings: Settings,
}

/// The program that this package builds, to upgrade to.
pub fn this_version() -> Release {
    Release {
        name: "this version".to_owned(),
        program: this_program().to_owned(),
        settings: asks().map_or(&[], |asks| asks.beside),
    }
}

/// What is left to do once the last release is gone for good, if anything is:
/// what this version is told, and how it runs from then on.
pub fn for_good() -> Option<(&'static [&'static str], Release)> {
    let then = asks()?.then;
    let before = this_version();
    let after = Release {
        name: format!("{} for good", before.name),
        settings: &[],
        ..before
    };
    Some((then, after))
}

fn this_program() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_bento"))
}

/// The last release that this version comes after, built from its tag unless
/// it was before. None where nothing has been released yet, as in a project
/// that is new.
pub fn last_release() -> Option<&'static Release> {
    static LAST: OnceLock<Option<Release>> = OnceLock::new();
    LAST.get_or_init(|| {
        let tag = env::var(FROM).ok().or_else(|| last_tag(repository()))?;
        Some(Release {
            program: build(&tag),
            name: tag,
            settings: &[],
        })
    })
    .as_ref()
}

/// The repository that this package is in.
fn repository() -> &'static Path {
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    package.parent().expect("the workspace's folder")
}

/// The tag of the last release before what is checked out in `repository`,
/// which may have been released itself since. A shallow clone does not know
/// what came before, so there it is the newest that it has.
///
/// The job that runs these tests finds the same one, to keep what they build
/// (.github/workflows/pull-request.yml).
fn last_tag(repository: &Path) -> Option<String> {
    let shallow = git(repository, &["rev-parse", "--is-shallow-repository"]).trim() == "true";
    let mut list = vec!["tag", "--list", "v*", "--no-contains", "HEAD"];
    if !shallow {
        list.extend(["--merged", "HEAD"]);
    }
    let last = newest(git(repository, &list).lines()).map(ToOwned::to_owned);
    if last.is_none() {
        assert!(
            !shallow,
            "this clone has no tag, and does not know what came before, so it does not say which \
             release is the last one: fetch both with `git fetch --tags --unshallow`, or name a \
             release in {FROM}"
        );
        println!("nothing has been released yet, so there is nothing to upgrade from");
    }
    last
}

/// The highest of the tags that name a release, `v1.2.3`.
fn newest<'t>(tags: impl Iterator<Item = &'t str>) -> Option<&'t str> {
    let version = |tag: &str| -> Option<[u64; 3]> {
        let numbers: Result<Vec<_>, _> =
            tag.strip_prefix('v')?.split('.').map(str::parse).collect();
        numbers.ok()?.try_into().ok()
    };
    tags.filter_map(|tag| Some((version(tag)?, tag)))
        .max()
        .map(|(_, tag)| tag)
}

/// The program of the release `tag`: built from what the repository holds
/// under it, in a folder that goes once the program is there, and kept under
/// the build folder for the next run.
fn build(tag: &str) -> PathBuf {
    let releases = Path::new(env!("CARGO_TARGET_TMPDIR")).join("releases");
    let folder = releases.join(tag);
    let program = folder.join(this_program().file_name().expect("the program's name"));
    if program.is_file() {
        return program;
    }
    println!("building {tag}, once, into {}", folder.display());
    fs::create_dir_all(&folder).expect("a folder for it");
    let work = tempfile::tempdir_in(&releases).expect("a folder to build it in");
    let [archive, source, target] =
        ["source.tar", "source", "target"].map(|at| work.path().join(at));
    fs::create_dir(&source).expect("a folder for its source");
    git(repository(), &["archive", "--output", utf_8(&archive), tag]);
    done(Command::new("tar").args(["-xf", utf_8(&archive), "-C", utf_8(&source)]));

    let cargo = env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let mut cargo = Command::new(cargo);
    cargo.current_dir(&source);
    // What Cargo says of this package is not for the build of another.
    let of_this_package = env::vars_os().map(|(name, _)| name).filter(|name| {
        let name = name.to_string_lossy();
        ["CARGO_MANIFEST_", "CARGO_PKG_"]
            .iter()
            .any(|start| name.starts_with(start))
    });
    of_this_package.for_each(|name| {
        cargo.env_remove(name);
    });
    cargo
        .args(["build", "--locked", "--package", env!("CARGO_PKG_NAME")])
        .args(["--target-dir", utf_8(&target)])
        // Without a target of its own, which would change where it is built.
        .env_remove("CARGO_BUILD_TARGET")
        // Half the size, and nobody steps through it.
        .env("CARGO_PROFILE_DEV_DEBUG", "false");
    done(&mut cargo);
    let built = target
        .join("debug")
        .join(program.file_name().expect("its name"));
    // In one step, so that a run which was stopped leaves none that is not
    // whole.
    fs::rename(&built, &program).unwrap_or_else(|err| panic!("{}: {err}", built.display()));
    program
}

fn utf_8(path: &Path) -> &str {
    path.to_str().expect("a path in UTF-8")
}

/// What git prints for `words`, in `repository`.
fn git(repository: &Path, words: &[&str]) -> String {
    let mut command = Command::new("git");
    command.current_dir(repository).args(words);
    // A hook's git names the repository that the hook is for.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
    done(&mut command)
}

/// What `command` prints, once it has ended well.
fn done(command: &mut Command) -> String {
    let output = command.output();
    let output = output.unwrap_or_else(|err| panic!("{command:?}: {err}"));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{command:?}: {said}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn the_last_release_is_the_one_before_what_is_checked_out() {
    let repository = tempfile::tempdir().expect("a folder");
    let at = repository.path();
    git(at, &["init", "--quiet"]);
    let commit = |tag: Option<&str>| {
        let who = ["-c", "user.name=a", "-c", "user.email=a@example.com"];
        let unsigned = ["-c", "commit.gpgSign=false", "-c", "tag.gpgSign=false"];
        let one_more = ["commit", "--quiet", "--allow-empty", "--message", "more"];
        git(at, &[&who[..], &unsigned, &one_more].concat());
        if let Some(tag) = tag {
            git(at, &[&unsigned[..], &["tag", tag]].concat());
        }
        last_tag(at)
    };

    assert_eq!(commit(None), None, "nothing has been released");
    assert_eq!(commit(Some("v0.9.0")), None, "this is the first release");
    assert_eq!(commit(Some("v0.10.0")).as_deref(), Some("v0.9.0"));
    assert_eq!(commit(None).as_deref(), Some("v0.10.0"));
    assert_eq!(commit(Some("v0.11.0-rc.1")).as_deref(), Some("v0.10.0"));
    assert_eq!(commit(Some("v0.11.0")).as_deref(), Some("v0.10.0"));
    git(at, &["checkout", "--quiet", "v0.10.0"]);
    assert_eq!(
        last_tag(at).as_deref(),
        Some("v0.9.0"),
        "v0.11.0 came later"
    );
}

#[test]
fn the_newest_release_is_the_one_with_the_highest_numbers() {
    let tags = [
        "v0.9.0",
        "v0.10.0",
        "v0.10.0-rc.1",
        "v0.2",
        "vault",
        "v0.9.12",
    ];
    assert_eq!(newest(tags.into_iter()), Some("v0.10.0"));
    assert_eq!(newest(["vault"].into_iter()), None);
}
