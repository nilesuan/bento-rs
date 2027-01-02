//! Who chooses what CI checks of a change. `cargo xtask affected` does, and it
//! is part of what a change may change: its own code could then say that it
//! needs no check. So a workflow asks xtask only while the change leaves all
//! that xtask is built from as `main` has it, and checks everything otherwise
//! ([ADR 0141](../../docs/adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)).
//!
//! These tests take the script of each workflow that asks, and run it as
//! GitHub does, in a repository made for the test, beside a `cargo` that
//! writes down what it is asked.
#![cfg(unix)]
// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

mod workflows;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Output},
    thread,
};

use checks::{
    affected::{Affected, load},
    integrations::Selection,
    workspace_root,
};
use tempfile::TempDir;
use workflows::{block, entry, indentation, workflows};

/// The workflow that asks xtask on each push, as the pushed branch has it.
const COMMIT: &str = ".github/workflows/commit.yml";

/// The workflow that asks xtask whatever the change touches: it reports, and
/// no check waits for it (ADR 0069).
const REPORTS: &str = "mutants.yml";

/// Changes to what xtask is built from, or to how git and Cargo go about it:
/// each would let a change choose its own checks.
const XTASK: &[&str] = &[
    ".cargo/config.toml",
    ".gitattributes",
    "Cargo.lock",
    "Cargo.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    // Built already, as Cargo would take it.
    "target/debug/xtask",
    "xtask/Cargo.toml",
    "xtask/build.rs",
    "xtask/src/affected.rs",
];

/// Changes to other files, some of which are named much the same.
const OTHERS: &[&str] = &[
    "docs/xtask.md",
    "modules/users/domain/Cargo.toml",
    "server/src/main.rs",
    "xtask.md",
];

/// What `main` changes once the branch of a change has left it: nothing of the
/// change, whatever that is compared with.
const NEWER: &str = "xtask/src/newer.rs";

/// What `main` changes once GitHub has merged the change into it, for the
/// pull request's checks: nothing of the change either.
const NEWEST: &[&str] = &[".github/dast/newest", "xtask/src/newest.rs"];

/// `main`, as the workflows name it. Git takes a branch or a tag that is
/// called `origin/main` for that name.
const MAIN: &str = "refs/remotes/origin/main";

/// What the `cargo` of these tests answers.
const ANSWER: &str = "packages=-p kernel";

type Outputs = BTreeMap<String, String>;

/// A step that asks `cargo xtask affected`, with what its job and its
/// workflow say around it.
#[derive(Clone)]
struct Asking {
    workflow: String,
    /// Whether it runs on the merge of a pull request, or on a branch.
    merges: bool,
    /// The keys of its job, and its own.
    keys: [BTreeSet<String>; 2],
    /// The actions that its job runs.
    actions: Vec<String>,
    /// Whether its job checks out the whole history.
    whole: bool,
    /// The step's `env:`, as written.
    env: BTreeMap<String, String>,
    script: String,
    /// The outputs of the step that the workflow reads.
    read: BTreeSet<String>,
}

/// Each step that asks, in every workflow whose jobs hold a check: once for
/// each way that it runs, since `fork.yml` calls `commit.yml` for the pull
/// request of a fork, on its merge (ADR 0210).
fn asking() -> Vec<Asking> {
    let workflows = workflows();
    let calls_for_a_pull_request = |name: &str| {
        let call = format!("uses: ./.github/workflows/{name} ");
        workflows
            .values()
            .any(|text| starts_on_a_pull_request(text) && text.contains(&call))
    };
    let mut found = Vec::new();
    for (name, text) in workflows.iter().filter(|(name, _)| *name != REPORTS) {
        let lines: Vec<&str> = text.lines().collect();
        let mut asked = 0;
        for (at, line) in lines.iter().enumerate() {
            if line.trim() != "run: |" {
                continue;
            }
            let script = block(&lines, at);
            if asks(&script) > 0 {
                asked += asks(&script);
                let step = read(name, text, &lines, at, script);
                if !step.merges && calls_for_a_pull_request(name) {
                    let mut called = step.clone();
                    called.merges = true;
                    found.push(called);
                }
                found.push(step);
            }
        }
        assert_eq!(
            asks(text),
            asked,
            "{name} asks xtask where this test does not look: ask in a script that starts with \
             `run: |` (ADR 0141)."
        );
    }
    for name in ["commit.yml", "dast.yml", "pull-request.yml"] {
        assert!(
            !workflows.contains_key(name) || found.iter().any(|step| step.workflow == name),
            "{name} asks xtask nothing that this test finds"
        );
    }
    found
}

/// Whether a pull request starts the workflow `text`.
fn starts_on_a_pull_request(text: &str) -> bool {
    text.lines().any(|line| line.trim() == "pull_request:")
}

/// How often `text` runs `cargo xtask affected`, on one line or over more: by
/// that alias, or with `cargo run` and its options, which name the package,
/// its folder or its program, and where `--` comes before what xtask is
/// asked.
fn asks(text: &str) -> usize {
    let words: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .flat_map(str::split_whitespace)
        .filter(|word| *word != "\\")
        .collect();
    (1..words.len())
        .filter(|&at| words[at].starts_with("affected"))
        .filter(|&at| match words[at - 1] {
            "--" => words[..at]
                .iter()
                .rev()
                .take_while(|word| !word.ends_with("cargo"))
                .any(|word| word.contains("xtask") || word.contains("bento-checks")),
            word => word.ends_with("xtask"),
        })
        .count()
}

fn read(workflow: &str, text: &str, lines: &[&str], run: usize, script: String) -> Asking {
    let above = |at: usize, indented: usize| {
        (0..at)
            .rev()
            .find(|&above| !lines[above].trim().is_empty() && indentation(lines[above]) < indented)
    };
    // Where what starts on line `at` ends: at the next line that is indented
    // less than `indented`.
    let ends = |at: usize, indented: usize| {
        (at + 1..lines.len())
            .find(|&at| !lines[at].trim().is_empty() && indentation(lines[at]) < indented)
            .unwrap_or(lines.len())
    };
    let step = above(run, indentation(lines[run])).expect("the step's first line");
    let steps = above(step, indentation(lines[step])).expect("`steps:`");
    let job = above(steps, indentation(lines[steps])).expect("the job's name");
    let job: Vec<_> = lines[job + 1..ends(job, indentation(lines[steps]))]
        .iter()
        .filter_map(|line| entry(line))
        .collect();
    let step: Vec<_> = lines[step..ends(run, indentation(lines[run]))]
        .iter()
        .filter_map(|line| entry(line))
        .collect();
    let keys = |entries: &[(usize, &str, &str)], line: usize| {
        entries
            .iter()
            .filter(|(column, ..)| *column == indentation(lines[line]))
            .map(|(_, key, _)| (*key).to_owned())
            .collect()
    };
    // The variables come after `env:`, up to the next key of the step.
    let env = step
        .iter()
        .skip_while(|(_, key, _)| *key != "env")
        .skip(1)
        .take_while(|(column, ..)| *column > indentation(lines[run]));
    Asking {
        workflow: workflow.to_owned(),
        merges: starts_on_a_pull_request(text),
        keys: [keys(&job, steps), keys(&step, run)],
        actions: job
            .iter()
            .filter(|(_, key, _)| *key == "uses")
            .map(|(.., action)| (*action).to_owned())
            .collect(),
        whole: job
            .iter()
            .any(|(_, key, value)| *key == "fetch-depth" && *value == "0"),
        env: env
            .map(|(_, name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        script,
        read: text
            .split("steps.affected.outputs.")
            .skip(1)
            .map(|rest| {
                rest.chars()
                    .take_while(|character| character.is_ascii_alphanumeric())
                    .collect()
            })
            .collect(),
    }
}

/// The values that `text`, in the format of `$GITHUB_OUTPUT`, gives.
fn outputs_of(text: &str) -> Outputs {
    let mut values = Outputs::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if let Some((name, end)) = line.split_once("<<") {
            let value: Vec<&str> = lines.by_ref().take_while(|line| *line != end).collect();
            values.insert(name.to_owned(), value.join("\n"));
        } else {
            let (name, value) = line.split_once('=').expect("<name>=<value>");
            values.insert(name.to_owned(), value.to_owned());
        }
    }
    values
}

/// What the workflow reads of what xtask prints for everything. DAST makes
/// one output of its own.
fn everything(step: &Asking) -> Outputs {
    let packages = load(&workspace_root()).expect("the workspace's packages");
    let mut all = Affected::all(&packages);
    // The workflow says so in a copy of this repository too, which may have
    // deleted the command that makes projects: the job that makes one asks
    // first whether the repository is Bento's own.
    all.project = true;
    let mut printed = outputs_of(&format!(
        "{}{}",
        all.github_output(),
        Selection::everywhere().github_output()
    ));
    printed.insert("server".to_owned(), "true".to_owned());
    step.read
        .iter()
        .map(|name| {
            let value = printed.get(name).unwrap_or_else(|| {
                panic!("{}: xtask prints no `{name}`", step.workflow);
            });
            (name.clone(), value.clone())
        })
        .collect()
}

/// A repository whose `main` has moved on since the branch of the change left
/// it, and a `cargo` that writes down what it is asked.
struct Repository(TempDir);

impl Repository {
    /// One whose branch changes `path`, checked out for `step`.
    fn changing(path: &str, step: &Asking) -> Self {
        Self::of(step, None, path, NEWER)
    }

    /// One whose branch changes `change`, and whose `main` changes `newer`
    /// after that, and then [`NEWEST`]. It is checked out for `step` as GitHub
    /// checks it out: the branch itself on a push, and on a pull request its
    /// merge, which was made before the last of these. The pull request goes
    /// into `main`, or into a branch that changes `below`, which its own
    /// starts from. `main` has this repository's `commit.yml` from the start,
    /// or, if that is `newer`, since the branch left it with an older one.
    fn of(step: &Asking, below: Option<&str>, change: &str, newer: &str) -> Self {
        let commit = workflows().remove("commit.yml").expect("commit.yml");
        let this = Self(TempDir::new().expect("a folder"));
        this.write(
            "bin/cargo",
            "#!/bin/sh\necho \"$*\" >> asked\necho \"$ANSWER\"\n",
        );
        let cargo = this.0.path().join("bin/cargo");
        fs::set_permissions(cargo, fs::Permissions::from_mode(0o755)).expect("a program");
        this.git(&["init", "--quiet", "--initial-branch", "main"]);
        for path in [XTASK, OTHERS].concat() {
            this.write(path, "as main has it\n");
        }
        this.write("main.txt", "");
        let older = commit.replace(" target xtask)", " xtask)");
        this.write(COMMIT, if newer == COMMIT { &older } else { &commit });
        this.commit("start");
        if let Some(path) = below {
            this.git(&["checkout", "--quiet", "-b", "below"]);
            this.write(path, "as the branch below has it\n");
            this.commit("below");
        }
        this.git(&["checkout", "--quiet", "-b", "change"]);
        this.write(change, "as the change has it\n");
        this.commit("change");
        this.git(&["checkout", "--quiet", "main"]);
        this.write(
            newer,
            if newer == COMMIT {
                &commit
            } else {
                "since the branch left main\n"
            },
        );
        this.commit("main moves on");
        this.git(&["checkout", "--quiet", "-b", "newest"]);
        for path in NEWEST {
            this.write(path, "since the merge\n");
        }
        this.commit("main moves on again");
        this.git(&["update-ref", MAIN, "newest"]);
        // Whoever may push can name a branch, or a tag, as git shortens main.
        this.git(&["branch", "origin/main", "change"]);
        this.git(&["tag", "origin/main", "change"]);
        if step.merges {
            let into = below.map_or("main", |_| "below");
            this.git(&["checkout", "--quiet", "--detach", into]);
            this.git(&[
                "merge",
                "--quiet",
                "--no-ff",
                "--message",
                "merge",
                "change",
            ]);
        } else {
            this.git(&["checkout", "--quiet", "change"]);
        }
        this
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().expect("a folder")).expect("the folder");
        fs::write(path, text).expect("the file");
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--message", message]);
    }

    fn git(&self, args: &[&str]) {
        let output = self.command("git", args).output().expect("git runs");
        assert!(output.status.success(), "git {args:?}: {output:?}");
    }

    /// `program`, to run in this repository. Git reads no settings but its
    /// own, and no variable: a git hook that runs these tests may name another
    /// repository in `GIT_DIR`, and they commit.
    fn command(&self, program: &str, args: &[&str]) -> Command {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .args(args)
            .current_dir(self.0.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        command
    }

    /// Runs the script of `step`, which passes. Returns the outputs, and what
    /// cargo was asked.
    fn run(&self, step: &Asking, env: &[(&str, &str)]) -> (Outputs, Option<String>) {
        let output = self.start(step, env);
        assert!(output.status.success(), "{}: {output:?}", step.workflow);
        self.result()
    }

    /// The outputs of the script that ran, and what cargo was asked.
    fn result(&self) -> (Outputs, Option<String>) {
        let written = fs::read_to_string(self.0.path().join("outputs")).expect("the outputs");
        let asked = fs::read_to_string(self.0.path().join("asked"));
        (
            outputs_of(&written),
            asked.ok().map(|asked| asked.trim_end().to_owned()),
        )
    }

    /// Runs the script of `step` with the values that GitHub puts in its
    /// `env:`, then with `env`.
    fn start(&self, step: &Asking, env: &[(&str, &str)]) -> Output {
        let path = std::env::var("PATH").expect("a PATH");
        let written = self.0.path().join("outputs");
        fs::write(&written, "").expect("the file");
        let mut bash = self.command("bash", &["-e", "-c", &step.script]);
        bash.env("PATH", format!("{}/bin:{path}", self.0.path().display()))
            .env("ANSWER", ANSWER)
            .env(
                "GITHUB_EVENT_NAME",
                if step.merges { "pull_request" } else { "push" },
            )
            .env("GITHUB_OUTPUT", &written);
        for (name, value) in &step.env {
            let value = value
                .replace("${{ inputs.all }}", "")
                .replace("${{ github.event.repository.default_branch }}", "main");
            assert!(!value.contains("${{"), "{}: {name}: {value}", step.workflow);
            bash.env(name, value);
        }
        bash.envs(env.iter().copied()).output().expect("bash runs")
    }
}

/// Checks that `step`, with `env` in its environment, calls for everything in
/// `repository`, without a word from xtask.
fn is_checked_by_everything(step: &Asking, repository: &Repository, env: &[(&str, &str)]) {
    let (outputs, asked) = repository.run(step, env);
    let case = format!("{}: {env:?}", step.workflow);
    assert_eq!(asked, None, "{case}: xtask was asked");
    assert_eq!(outputs, everything(step), "{case}");
}

#[test]
fn a_change_to_what_xtask_is_built_from_is_checked_by_everything() {
    for_each_step(|step| {
        for path in XTASK {
            is_checked_by_everything(step, &Repository::changing(path, step), &[]);
        }
    });
}

/// Runs `check` for each step that asks, all at the same time: each makes a
/// repository for each path that it tries.
fn for_each_step(check: impl Fn(&Asking) + Sync) {
    thread::scope(|threads| {
        for step in asking() {
            threads.spawn(|| {
                let step = step;
                check(&step);
            });
        }
    });
}

/// It may be pointed at `main` later, and GitHub keeps the checks that ran.
#[test]
fn a_pull_request_into_another_branch_is_compared_with_main() {
    for step in asking().iter().filter(|step| step.merges) {
        let stacked = Repository::of(step, Some("xtask/build.rs"), "docs/xtask.md", NEWER);
        is_checked_by_everything(step, &stacked, &[]);
    }
}

#[test]
fn a_change_that_leaves_xtask_alone_is_checked_as_xtask_says() {
    for_each_step(|step| {
        for path in OTHERS {
            let (outputs, asked) = Repository::changing(path, step).run(step, &[]);
            let case = format!("{}: {path}", step.workflow);
            let asked = asked.unwrap_or_else(|| panic!("{case}: xtask was not asked"));
            let (command, expected) = if step.read.contains("server") {
                (
                    format!("--locked xtask affected --base {MAIN}"),
                    "server=false",
                )
            } else {
                (
                    format!("--locked xtask affected --base {MAIN} --github"),
                    ANSWER,
                )
            };
            assert_eq!(asked, command, "{case}");
            assert_eq!(outputs, outputs_of(expected), "{case}");
        }
    });
}

/// xtask gives the settings of DAST's scans to no package.
#[test]
fn a_change_to_the_scans_settings_is_scanned() {
    const SETTINGS: &str = ".github/dast/settings";
    for step in asking().iter().filter(|step| step.read.contains("server")) {
        let (outputs, _) = Repository::changing(SETTINGS, step).run(step, &[]);
        assert_eq!(outputs, outputs_of("server=true"));
    }
}

#[test]
fn a_run_of_everything_asks_nothing() {
    for step in asking() {
        // ci.yml's, and DAST's on main.
        let env = [("ALL", "true"), ("GITHUB_EVENT_NAME", "push")];
        let repository = Repository::changing("server/src/main.rs", &step);
        is_checked_by_everything(&step, &repository, &env);
    }
}

#[test]
fn a_change_that_cannot_be_compared_is_checked_by_everything() {
    for step in asking() {
        let repository = Repository::changing("server/src/main.rs", &step);
        is_checked_by_everything(&step, &repository, &[("BASE", "refs/remotes/origin/gone")]);
    }
}

/// A push asks as its branch's `commit.yml` does. In that of a branch that
/// left `main` before ADR 0141, the branch's own xtask may choose, or a cache.
#[test]
fn a_branch_that_may_have_chosen_its_checks_is_refused() {
    let steps = asking();
    for step in steps
        .iter()
        .filter(|step| step.workflow == "pull-request.yml")
    {
        for change in ["Cargo.lock", "docs/xtask.md"] {
            let behind = Repository::of(step, None, change, COMMIT);
            let output = behind.start(step, &[]);
            assert!(!output.status.success(), "{change}: {output:?}");
            let says = String::from_utf8_lossy(&output.stdout);
            assert!(says.contains("::error::"), "{change}: {output:?}");
            assert_eq!(behind.result(), (Outputs::new(), None), "{change}");
            // Called from ci.yml, it checks a commit of main.
            let main = [("ALL", "true"), ("GITHUB_EVENT_NAME", "push")];
            is_checked_by_everything(step, &behind, &main);
        }
    }
}

/// GitHub keeps the checks of a pull request that is pointed at another
/// branch, and starts no run. So one that was not into `main` must lack those
/// that the ruleset requires.
#[test]
fn only_a_pull_request_into_main_gets_the_checks_that_are_required() {
    let workflows = workflows();
    for (name, next) in [
        ("fork.yml", "\n"),
        ("pull-request.yml", "  workflow_call:\n"),
    ] {
        if let Some(text) = workflows.get(name) {
            let starts = format!("\non:\n  pull_request:\n    branches: [main]\n{next}");
            assert!(
                text.contains(&starts),
                "{name} must start on no pull request but one into main (ADR 0141)."
            );
        }
    }
}

#[test]
fn a_workflow_that_asks_is_found_however_it_asks() {
    for (text, times) in [
        ("cargo xtask affected --base main", 1),
        ("cargo --locked xtask \\\n  affected", 1),
        ("run: >\n  cargo xtask\n  affected", 1),
        (
            "cargo run --package bento-checks --locked -- affected --github",
            1,
        ),
        ("cargo run --locked --bin xtask -- affected", 1),
        ("cargo run --manifest-path xtask/Cargo.toml -- affected", 1),
        (
            "packages=$(cargo xtask affected)\ntarget/debug/xtask affected",
            2,
        ),
        ("cargo xtask migrations\nid: affected", 0),
        ("# cargo xtask affected", 0),
        (
            "cargo run --package bento-checks\ncargo test -- affected",
            0,
        ),
    ] {
        assert_eq!(asks(text), times, "{text}");
    }
}

#[test]
fn no_workflow_takes_another_branch_for_main() {
    for (name, text) in workflows() {
        let lines = text.lines().map(str::trim_start);
        for line in lines.filter(|line| !line.starts_with('#')) {
            for (at, _) in line.match_indices("origin/") {
                assert!(
                    line[..at].ends_with("refs/remotes/"),
                    "{name}: `{line}`: git takes a branch or a tag that is called `origin/…` for \
                     that name. Write `refs/remotes/origin/…` (ADR 0141)."
                );
            }
        }
    }
}

/// A cache that an earlier push of the same branch saved could hold an xtask
/// that says what that push's author wants. And where a job, or its step, does
/// not run, or may fail, its outputs may be empty: each job that waits for
/// them is then skipped, and counts as passed.
#[test]
fn the_job_that_asks_xtask_always_runs_and_restores_nothing() {
    for step in asking() {
        let workflow = &step.workflow;
        for action in &step.actions {
            assert!(
                ["actions/checkout@", "dtolnay/rust-toolchain@"]
                    .iter()
                    .any(|known| action.starts_with(known)),
                "{workflow}: the job that asks xtask runs {action}. What it runs before must \
                 leave nothing that a change could have written, such as a cache of what xtask is \
                 compiled from (ADR 0141)."
            );
        }
        assert!(
            step.whole,
            "{workflow}: the job that asks xtask needs the whole history, `fetch-depth: 0`, to \
             find where the change left main."
        );
        let known: [&[&str]; 2] = [
            &["name", "outputs", "runs-on", "steps"],
            &["env", "id", "name", "run"],
        ];
        for (keys, known) in step.keys.iter().zip(known) {
            assert!(
                keys.iter().map(String::as_str).eq(known.iter().copied()),
                "{workflow}: the job that asks xtask, or its step, has the keys {keys:?} in place \
                 of {known:?}. With an `if:` or a `continue-on-error:`, for one, its outputs may \
                 be empty, and the jobs that wait for them skipped (ADR 0141)."
            );
        }
    }
}
