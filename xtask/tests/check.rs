//! `cargo xtask check` in a small project of its own, whose Cargo and tools
//! are scripts: each notes how it was called, and fails where a test has it
//! fail. So what the command runs, and what it says, is tested in seconds.
#![cfg(unix)]
// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::panic)]

use std::{
    fs,
    os::unix::fs::{PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    process::{Command, Output},
};

use tempfile::TempDir;

/// The CI of the project: three tools, each named another way, and a step
/// that no list of the command's has.
const CI: &str = "name: CI
on:
  push:
    branches: [main]
  pull_request:
jobs:
  test:
    name: Format, lint and test
    steps:
      - uses: actions/checkout@v7
      - run: cargo fmt --all --check
      - run: cargo clippy --workspace --all-targets --locked -- -D warnings
      - run: cargo test --workspace --locked -- --include-ignored
      - run: cargo --locked xtask prove
      - run: npm run build
  dependencies:
    name: Dependencies
    steps:
      - uses: taiki-e/install-action@v2
        with:
          tool: cargo-deny@0.22.3
      - run: cargo deny --locked check
  workflows:
    name: Workflow lint
    steps:
      - uses: docker://rhysd/actionlint:1.7.12@sha256:0a1b
        with:
          args: -color
";

/// Cargo, which answers `metadata` itself, writes the snapshots where a test
/// of the project's would, and fails what `$FAILS` names.
const CARGO: &str = r#"#!/bin/sh
if [ "$1" = metadata ]; then exec "$REAL_CARGO" "$@"; fi
if [ "$*" = "deny --version" ]; then
  [ -n "$DENY" ] && echo "cargo-deny $DENY"
  exit
fi
echo "cargo $*" >> "$LOG"
if [ "$UPDATE_SNAPSHOTS" = 1 ]; then echo '{"new": true}' > server/openapi.json; fi
for command in $FAILS; do
  if [ "$1" = "$command" ]; then
    echo "test one ... ok"
    echo "the $command went wrong" >&2
    exit 1
  fi
done
"#;

/// A project with a commit on `main`, which its `origin/main` is at.
struct Project(TempDir);

impl Project {
    fn new() -> Self {
        let project = Self(tempfile::tempdir().expect("a folder"));
        project.write(
            "Cargo.toml",
            "[workspace]\nmembers = [\"server\", \"xtask\"]\nresolver = \"3\"\n\n\
             [workspace.package]\nrust-version = \"1.95.0\"\n",
        );
        for (package, main) in [("server", "shop"), ("xtask", "xtask")] {
            project.write(
                &format!("{package}/Cargo.toml"),
                &format!(
                    "[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                     [[bin]]\nname = \"{main}\"\npath = \"src/main.rs\"\n"
                ),
            );
            project.write(&format!("{package}/src/main.rs"), "fn main() {}\n");
        }
        project.write("server/openapi.json", "{}\n");
        project.write(".github/workflows/ci.yml", CI);
        project.write(".gitignore", "/target\n/bin\n/log\n/Cargo.lock\n");
        project.program("cargo", CARGO);
        let git = program("git").expect("git");
        symlink(git, project.path().join("bin/git")).expect("git, among the tools");
        for args in [
            &["init", "--quiet", "--initial-branch", "main"][..],
            &["add", "--all"],
            &["commit", "--quiet", "--message", "chore: start"],
            &["update-ref", "refs/remotes/origin/main", "HEAD"],
        ] {
            project.git(args);
        }
        project
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.path().join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        fs::write(path, text).expect("the file");
    }

    /// Gives the project's machine a program.
    fn program(&self, name: &str, script: &str) {
        let path = format!("bin/{name}");
        self.write(&path, script);
        let may_run = fs::Permissions::from_mode(0o755);
        fs::set_permissions(self.path().join(path), may_run).expect("a program");
    }

    fn git(&self, args: &[&str]) -> String {
        let who = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        let output = clean(Command::new("git").args(who).args(args))
            // The settings of whoever runs the tests may sign each commit.
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(self.path())
            .output()
            .expect("git");
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).expect("UTF-8")
    }

    /// Runs `cargo xtask check` with `args`, on a machine that has the
    /// project's programs alone, and `env`.
    fn check(&self, args: &[&str], env: &[(&str, &str)]) -> Ran {
        let bin = self.path().join("bin");
        let log = self.path().join("log");
        let _ = fs::remove_file(&log);
        let Output {
            status,
            stdout,
            stderr,
        } = clean(
            Command::new(env!("CARGO_BIN_EXE_xtask"))
                .arg("check")
                .args(args),
        )
        .current_dir(self.path())
        .env("CARGO_MANIFEST_DIR", self.path().join("xtask"))
        .env("REAL_CARGO", program("cargo").expect("cargo"))
        .env("CARGO", bin.join("cargo"))
        .env("PATH", bin)
        .env("LOG", &log)
        .env_remove("DATABASE_URL")
        .envs(env.iter().copied())
        .output()
        .expect("xtask");
        let text = |bytes| String::from_utf8(bytes).expect("UTF-8");
        Ran {
            passed: status.success(),
            said: text(stdout),
            complained: text(stderr),
            ran: fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect(),
        }
    }
}

/// What came of a run.
struct Ran {
    passed: bool,
    said: String,
    complained: String,
    /// The commands that the project's programs noted.
    ran: Vec<String>,
}

impl Ran {
    #[track_caller]
    fn says(&self, text: &str) {
        assert!(
            self.said.contains(text),
            "no `{text}` in:\n{}\n{}",
            self.said,
            self.complained
        );
    }

    /// The line of the table for `check`, and the one below it.
    #[track_caller]
    fn row(&self, check: &str) -> (&str, &str) {
        let starts = format!("{check}  ");
        let mut lines = self.said.lines().rev();
        let mut below = "";
        let row = lines.find(|line| {
            let it_is = line.starts_with(&starts);
            if !it_is {
                below = line;
            }
            it_is
        });
        let Some(row) = row else {
            panic!("no {check} in:\n{}", self.said);
        };
        (row, below.trim())
    }

    fn last(&self) -> &str {
        self.said.trim_end().lines().last().unwrap_or_default()
    }
}

/// `command` without what a Git hook that runs the tests says of its own
/// repository.
fn clean(command: &mut Command) -> &mut Command {
    for name in ["GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE", "GIT_PREFIX"] {
        command.env_remove(name);
    }
    command
}

/// Where the program `name` is on this machine.
fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|folder| folder.join(name))
        .find(|file| file.is_file())
}

/// The checks of a change to the server, as the project's CI makes them, for
/// what it affects: the server, and the `xtask` that reads every package.
const OF_THE_SERVER: [&str; 5] = [
    "cargo fmt --all --check",
    "cargo xtask migrations",
    "cargo clippy -p server -p xtask --all-targets --locked -- -D warnings",
    "cargo test -p server -p xtask --locked --no-fail-fast",
    "cargo xtask prove -p server -p xtask",
];

#[test]
fn a_change_is_checked_before_it_is_committed() {
    let project = Project::new();
    // One file that Git does not know yet, and one that it does.
    project.write("server/src/new.rs", "");
    project.write("server/src/main.rs", "mod new;\n\nfn main() {}\n");

    let ran = project.check(&[], &[]);

    ran.says("2 files differ from origin/main, which affects 2 packages: server, xtask.");
    assert!(ran.passed, "{}", ran.said);
    assert_eq!(ran.ran, OF_THE_SERVER);
    ran.says("CI=true cargo test -p server -p xtask --locked --no-fail-fast");
    ran.says("Not committed, so CI will not see it: server/src/main.rs and 1 more.");
    // What the project has added to its CI is named, and is no failure.
    ran.says("Left to CI:\n- Format, lint and test, in ci.yml: npm run build\n");
    // Its CI asks nobody what a change affects.
    ran.says("CI checks every package of this change, as --all does here.\n");
    assert!(
        ran.last().starts_with("What ran passed.") && ran.last().ends_with("so does --all."),
        "{}",
        ran.said
    );
}

#[test]
fn a_document_has_the_checks_of_the_documents_alone() {
    let project = Project::new();
    project.write("docs/notes.md", "# Notes\n");
    let ran = project.check(&[], &[]);
    ran.says("1 file differs from origin/main, which affects one package: xtask.");
    let server = ran.ran.iter().find(|line| line.contains("server"));
    assert_eq!(server, None);
    assert!(ran.passed, "{}", ran.said);
}

#[test]
fn a_change_that_affects_no_package_is_not_said_to_have_passed() {
    let project = Project::new();
    project.write("Dockerfile", "FROM scratch\n");
    let (only_cargo, _) = CI.split_once("  workflows:").expect("its next job");
    project.write(".github/workflows/ci.yml", only_cargo);
    for args in [
        &["add", "--all"][..],
        &["commit", "--quiet", "-m", "ci: fewer"],
    ] {
        project.git(args);
    }
    project.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    project.write("Dockerfile", "FROM scratch\nUSER 1\n");

    let ran = project.check(&[], &[]);

    ran.says("1 file differs from origin/main, which affects no package. CI checks every package");
    assert_eq!(
        ran.last(),
        "Nothing was checked: the change affects no package. CI checks every package of this \
         change, and not only those that it affects: so does --all."
    );
    assert!(ran.passed && ran.ran.is_empty(), "{}", ran.said);
}

#[test]
fn it_goes_on_once_a_check_has_failed() {
    let project = Project::new();
    project.write("server/src/main.rs", "fn main() { }\n");

    let ran = project.check(&[], &[("FAILS", "fmt clippy")]);

    assert!(!ran.passed);
    assert_eq!(ran.ran, OF_THE_SERVER);
    ran.says("the fmt went wrong\nFormat FAILED");
    ran.says("the clippy went wrong\nLint FAILED");
    assert!(!ran.said.contains("test one ... ok"), "{}", ran.said);
    assert!(
        ran.last().starts_with("FAILED: Format, Lint."),
        "{}",
        ran.said
    );
}

#[test]
fn a_tool_runs_at_the_version_of_ci_or_not_at_all() {
    let project = Project::new();
    project.write("server/src/main.rs", "fn main() { }\n");
    let of_deny = "cargo deny --locked check".to_owned();

    let none = project.check(&[], &[]);
    none.says("cargo-deny 0.22.3 is not installed");
    none.says("- Dependencies: cargo install cargo-deny --version 0.22.3 --locked\n");
    none.says("actionlint 1.7.12 is not installed");
    none.says("\nWhat ran passed. CI makes the checks that did not run, or only in part. ");
    // CI makes what could not be made here.
    assert!(none.passed && !none.ran.contains(&of_deny), "{}", none.said);

    let other = project.check(&[], &[("DENY", "0.22.1")]);
    other.says("cargo-deny 0.22.1 is installed, and CI runs 0.22.3");
    assert!(other.passed && !other.ran.contains(&of_deny));

    let cis = project.check(&[], &[("DENY", "0.22.3")]);
    assert!(cis.passed && cis.ran.contains(&of_deny), "{}", cis.said);

    // CI runs whichever is the newest then, and this cannot know which.
    project.write(
        ".github/workflows/ci.yml",
        &CI.replace("cargo-deny@0.22.3", "cargo-deny"),
    );
    let any = project.check(&[], &[("DENY", "0.22.3")]);
    any.says("no workflow says which cargo-deny it runs");
    assert!(any.passed && !any.ran.contains(&of_deny), "{}", any.said);
}

/// Checks that each leave out a part which CI makes, or cannot run at all in
/// some clones.
const MORE: &str = "name: More
on: [pull_request]
jobs:
  secrets:
    steps:
      - uses: docker://ghcr.io/betterleaks/betterleaks:v1.10.1@sha256:0a1b
        with:
          args: >-
            git . --config .github/betterleaks.toml --log-opts=HEAD --redact
            --no-banner --verbose
  security:
    steps:
      - uses: docker://ghcr.io/zizmorcore/zizmor:1.33.1@sha256:0a1b
        with:
          args: --min-severity low .
  rest:
    steps:
      - name: Install oasdiff
        env:
          VERSION: 1.46.0
        run: curl --output oasdiff https://example.com/$VERSION
      - run: |
          oasdiff breaking base.json \"$GITHUB_WORKSPACE/server/openapi.json\" --fail-on ERR \\
            --severity-levels \"$GITHUB_WORKSPACE/server/openapi-levels.txt\" \\
            --err-ignore \"$GITHUB_WORKSPACE/server/openapi-breaking.md\" \\
            --allow-external-refs=false
  graphql:
    steps:
      - run: cargo --locked xtask graphql-compatibility --base \"$BASE\"
";

/// A tool of [`MORE`] that says it has the version that is there, and notes
/// what else it is asked.
fn tool(version: &str) -> String {
    format!(
        "#!/bin/sh\ncase \"$1\" in version|--version) echo {version};; \
         *) echo \"$0 $*\" | sed 's|.*/bin/||' >> \"$LOG\";; esac\n"
    )
}

/// A project whose CI has [`MORE`], on a machine with the tools for it.
fn with_more() -> Project {
    let project = Project::new();
    project.write(".github/workflows/more.yml", MORE);
    project.program("betterleaks", &tool("1.10.1"));
    project.program("zizmor", &tool("1.33.1"));
    project.program("oasdiff", &tool("1.46.0"));
    let sed = program("sed").expect("sed");
    symlink(sed, project.path().join("bin/sed")).expect("sed, among the tools");
    project.git(&["add", "--all"]);
    project.git(&["commit", "--quiet", "--message", "ci: check more"]);
    project.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    project
}

#[test]
fn a_check_that_leaves_out_a_part_says_which() {
    let project = with_more();
    project.write("server/src/main.rs", "fn main() { }\n");

    let ran = project.check(&[], &[]);

    assert!(ran.passed, "{}", ran.said);
    let (scan, leaves_out) = ran.row("Secrets");
    assert!(scan.contains("in part"), "{scan}");
    assert_eq!(leaves_out, "not what is not committed yet");
    let (security, leaves_out) = ran.row("Workflow security");
    assert!(security.contains("in part"), "{security}");
    assert!(security.ends_with("zizmor --min-severity low --offline ."));
    assert_eq!(
        leaves_out,
        "not the audits that ask GitHub, which CI makes with a token of its own"
    );

    project.git(&["commit", "--quiet", "--all", "--message", "feat: more room"]);
    let committed = project.check(&[], &[]);
    let (scan, _) = committed.row("Secrets");
    assert!(scan.contains("passed"), "{scan}");
}

#[test]
fn a_clone_that_lacks_the_base_is_told_what_was_not_compared() {
    let project = with_more();
    project.write("server/src/main.rs", "fn main() { }\n");
    project.git(&["commit", "--quiet", "--all", "--message", "feat: more room"]);
    let has = |ran: &Ran, command: &str| {
        let it_ran = ran.ran.iter().any(|it| it.starts_with(command));
        assert!(it_ran, "{command}: {}", ran.said);
    };
    let here = project.check(&[], &[]);
    has(&here, "oasdiff breaking");
    has(&here, "cargo xtask graphql-compatibility");
    let since = project.check(&["--base", "HEAD~1"], &[]);
    has(&since, "cargo xtask graphql-compatibility --base HEAD~1");
    has(&since, "cargo xtask migrations --base HEAD~1");

    // A clone of one branch.
    project.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    let none = project.check(&[], &[]);
    let not_compared = |ran: &Ran, lacks: &str| {
        for api in ["REST compatibility", "GraphQL compatibility"] {
            let (row, _) = ran.row(api);
            assert!(row.contains("not run") && row.ends_with(lacks), "{row}");
        }
        let (migrations, leaves_out) = ran.row("Migrations");
        assert!(migrations.contains("in part"), "{migrations}");
        let new = "not the new ones against those that are merged: ";
        assert_eq!(leaves_out, format!("{new}{lacks}"));
    };
    not_compared(&none, "there is no origin/main here");
    none.says("- REST compatibility: git fetch origin main:refs/remotes/origin/main, or --base");
    assert!(none.passed, "{}", none.said);

    // A shallow one, which has both ends, and not what leads from one to the
    // other.
    let (tip, base) = (commit(&project, "HEAD"), commit(&project, "HEAD~1"));
    project.git(&["update-ref", "refs/remotes/origin/main", &base]);
    project.write(".git/shallow", &format!("{tip}\n"));
    let shallow = project.check(&[], &[]);
    assert!(
        !shallow.passed && shallow.ran.is_empty(),
        "{}",
        shallow.said
    );
    let lacks = "this clone lacks the commit where the change left origin/main";
    assert_eq!(
        shallow.complained.trim_end(),
        format!(
            "error: {lacks}, so what changed since is not known. Get it with `git fetch \
             --unshallow`, or check everything with --all."
        )
    );
    let all = project.check(&["--all"], &[]);
    not_compared(&all, lacks);
    all.says("not the commits that this shallow clone lacks\n");
    assert!(all.passed, "{}", all.said);
}

/// The commit that `name` names.
fn commit(project: &Project, name: &str) -> String {
    project.git(&["rev-parse", name]).trim().to_owned()
}

#[test]
fn a_projects_own_service_is_named_where_ci_runs_its_tests() {
    let project = Project::new();
    project.write(
        "server/tests/search.rs",
        "mod search {\n    #[test]\n    #[ignore = \"needs Elasticsearch\"]\n    fn finds() {}\n}\n",
    );
    project.write(
        "server/tests/orders.rs",
        "mod postgres {\n    #[test]\n    #[ignore = \"needs DATABASE_URL\"]\n    fn keeps() {}\n}\n",
    );

    let ran = project.check(&[], &[("DATABASE_URL", "postgres://here")]);

    ran.says(
        "not the ignored tests of no service that Bento knows: search::finds in \
         server/tests/search.rs\n",
    );
    ran.says(
        "- Tests without services: start what they need, and cargo test -p server -p xtask \
         --locked -- --include-ignored\n",
    );
    // Those of a service that it knows run, and the line says where.
    ran.says("--ignored postgres::  # with postgres at DATABASE_URL\n");
    assert!(ran.passed, "{}", ran.said);
}

#[test]
fn an_image_of_cis_that_is_here_runs_in_place_of_a_tool() {
    let project = Project::new();
    project.write("server/src/main.rs", "fn main() { }\n");
    project.program("docker", "#!/bin/sh\necho \"docker $*\" >> \"$LOG\"\n");
    let ran = project.check(&[], &[]);
    let root = fs::canonicalize(project.path()).expect("the project");
    let runs = ran.ran.iter().filter(|line| line.starts_with("docker run"));
    let runs: Vec<String> = runs
        .map(|line| line.replace(&root.display().to_string(), "<root>"))
        .map(|line| line.replace(&project.path().display().to_string(), "<root>"))
        .collect();
    assert_eq!(
        runs,
        [
            "docker run --rm --network none --volume <root>:<root>:ro --workdir <root> \
          rhysd/actionlint:1.7.12@sha256:0a1b"
        ]
    );
    assert!(ran.passed, "{}", ran.said);
}

#[test]
fn a_list_runs_nothing() {
    let project = Project::new();
    project.write("server/src/main.rs", "fn main() { }\n");
    let ran = project.check(&["--list", "--fix"], &[("FAILS", "fmt clippy test")]);
    ran.says("would run");
    ran.says("UPDATE_SNAPSHOTS=1 cargo test -p server --test api");
    assert!(ran.last().starts_with("Nothing was run."), "{}", ran.said);
    assert!(ran.passed && ran.ran.is_empty(), "{:?}", ran.ran);
}

#[test]
fn the_format_and_the_snapshots_are_written_before_they_are_checked() {
    let project = Project::new();
    project.write("server/src/main.rs", "fn main() { }\n");
    let ran = project.check(&["--fix"], &[]);
    let snapshots = "cargo test -p server --test api --locked -- schema openapi built_ins";
    let fixes = ["cargo fmt --all", snapshots];
    assert_eq!(ran.ran, [&fixes[..], &OF_THE_SERVER].concat());
    ran.says("Written anew, for you to read before you commit it:\n- server/openapi.json\n");
    // What is as it was is not new.
    let again = project.check(&["--fix"], &[]);
    assert!(!again.said.contains("Written anew"), "{}", again.said);
    assert!(ran.passed && again.passed);
}

#[test]
fn everything_is_checked_without_a_branch_to_compare_with() {
    let project = Project::new();
    let nothing = project.check(&[], &[]);
    nothing.says("Nothing differs from origin/main, so there is nothing to check.");
    assert!(nothing.passed && nothing.ran.is_empty());

    let everything = [
        "cargo fmt --all --check",
        "cargo xtask migrations --all",
        "cargo clippy --workspace --all-targets --locked -- -D warnings",
        "cargo test --workspace --locked --no-fail-fast",
        "cargo xtask prove --workspace",
    ];
    let all = project.check(&["--all"], &[]);
    all.says("Everything is checked, as on `main`.");
    let mut expected = everything.to_vec();
    // The new migrations as well, where there is a branch to tell them from.
    expected.insert(2, "cargo xtask migrations");
    assert_eq!(all.ran, expected);

    // As in a project that was made just now.
    project.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
    let new = project.check(&[], &[]);
    new.says("There is no origin/main to compare with, so everything is checked.");
    assert!(new.passed, "{}", new.said);
    assert_eq!(new.ran, everything);
}

#[test]
fn what_it_does_not_know_is_refused() {
    let project = Project::new();
    for args in [&["--quick"][..], &["server"], &["--base"]] {
        let ran = project.check(args, &[]);
        assert!(!ran.passed && ran.ran.is_empty(), "{args:?}: {}", ran.said);
        assert!(ran.complained.contains("check  "), "{}", ran.complained);
    }
    let ran = project.check(&["--base", "nowhere"], &[]);
    assert!(!ran.passed && ran.ran.is_empty());
    assert!(
        ran.complained
            .contains("git knows no `nowhere` to compare with"),
        "{}",
        ran.complained
    );
}
