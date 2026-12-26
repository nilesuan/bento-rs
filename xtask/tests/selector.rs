//! Who chooses what CI checks of a change. `cargo xtask affected` does, and it
//! is part of what a change may change: its own code could then say that it
//! needs no check. So a workflow asks xtask only while the change leaves all
//! that xtask is built from as the base has it, and checks everything
//! otherwise
//! ([ADR 0141](../../docs/adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)).
//!
//! These tests take the script of each workflow that asks, and run it as
//! GitHub does, in a repository made for the test, beside a `cargo` that
//! writes down what it is asked.
#![cfg(unix)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::PermissionsExt,
    process::Command,
};

use tempfile::TempDir;
use xtask::{
    affected::{Affected, load},
    integrations::Selection,
    workspace_root,
};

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

/// What the `cargo` of these tests answers.
const ANSWER: &str = "packages=-p kernel";

type Outputs = BTreeMap<String, String>;

/// A step that asks `cargo xtask affected`, with what its job and its
/// workflow say around it.
struct Asking {
    workflow: String,
    /// The actions that its job runs.
    actions: Vec<String>,
    /// The step's `env:`, as written.
    env: BTreeMap<String, String>,
    script: String,
    /// The outputs of the step that the workflow reads.
    read: BTreeSet<String>,
}

/// Each step that asks, in every workflow whose jobs hold a check. A project
/// that is checked elsewhere has none.
fn asking() -> Vec<Asking> {
    let folder = workspace_root().join(".github/workflows");
    let Ok(files) = fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for file in files {
        let path = file.expect("a file").path();
        let name = path.file_name().expect("a name").to_string_lossy();
        if name == REPORTS || !(name.ends_with(".yml") || name.ends_with(".yaml")) {
            continue;
        }
        let text = fs::read_to_string(&path).expect("a workflow");
        let lines: Vec<&str> = text.lines().collect();
        for (at, line) in lines.iter().enumerate() {
            if line.trim() != "run: |" {
                continue;
            }
            let script = block(&lines, at);
            if script.contains("xtask affected") {
                found.push(read(&name, &text, &lines, at, script));
            }
        }
    }
    for name in ["commit.yml", "pull-request.yml"] {
        assert!(
            !folder.join(name).exists() || found.iter().any(|step| step.workflow == name),
            "{name} asks xtask in no script that this test finds: `run: |`"
        );
    }
    found
}

fn read(workflow: &str, text: &str, lines: &[&str], run: usize, script: String) -> Asking {
    let keys = indentation(lines[run]);
    let above = |at: usize, indented: usize| {
        (0..at)
            .rev()
            .find(|&above| !lines[above].trim().is_empty() && indentation(lines[above]) < indented)
    };
    let step = above(run, keys).expect("the step's first line");
    let steps = above(step, indentation(lines[step])).expect("`steps:`");
    let job = above(steps, indentation(lines[steps])).expect("the job's name");
    let job_ends = (job + 1..lines.len())
        .find(|&at| {
            !lines[at].trim().is_empty() && indentation(lines[at]) <= indentation(lines[job])
        })
        .unwrap_or(lines.len());
    let env = (step..run)
        .find(|&at| lines[at].trim() == "env:")
        .map(|at| block(lines, at))
        .unwrap_or_default();
    Asking {
        workflow: workflow.to_owned(),
        actions: lines[job..job_ends]
            .iter()
            .filter_map(|line| line.trim_start_matches([' ', '-']).strip_prefix("uses: "))
            .map(str::to_owned)
            .collect(),
        env: env
            .lines()
            .filter_map(|line| line.split_once(": "))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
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

/// The lines below line `at` that are indented further, without the
/// indentation of the first.
fn block(lines: &[&str], at: usize) -> String {
    let indented = lines.get(at + 1).map_or(0, |line| indentation(line));
    lines[at + 1..]
        .iter()
        .take_while(|line| line.trim().is_empty() || indentation(line) > indentation(lines[at]))
        .map(|line| line.get(indented..).unwrap_or_default().to_owned() + "\n")
        .collect()
}

/// How far the keys of `line` are from its start: past the `- ` of a step.
fn indentation(line: &str) -> usize {
    line.len() - line.trim_start().len()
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
    let mut printed = outputs_of(&format!(
        "{}{}",
        Affected::all(&packages).github_output(),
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

/// A repository whose `main` has moved on, xtask included, since the branch
/// of the change left it, and a `cargo` that writes down what it is asked.
struct Repository(TempDir);

impl Repository {
    /// One whose branch changes `path`, checked out for `step` as GitHub
    /// checks it out: the branch itself on a push, and on a pull request its
    /// merge, whose first parent is `main`.
    fn changing(path: &str, step: &Asking) -> Self {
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
        this.commit("start");
        this.git(&["checkout", "--quiet", "-b", "change"]);
        this.write(path, "as the change has it\n");
        this.commit("change");
        this.git(&["checkout", "--quiet", "main"]);
        // Not of the change, whatever it is compared with.
        this.write("xtask/src/newer.rs", "since the branch left main\n");
        this.commit("main moves on");
        this.git(&["update-ref", "refs/remotes/origin/main", "main"]);
        if step.env["BASE"].starts_with("origin/") {
            this.git(&["checkout", "--quiet", "change"]);
        } else {
            this.git(&["checkout", "--quiet", "--detach"]);
            this.git(&[
                "merge",
                "--quiet",
                "--no-ff",
                "--message",
                "merge",
                "change",
            ]);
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

    /// Runs the script of `step` with the values that GitHub puts in its
    /// `env:`, then with `env`. Returns the outputs, and what cargo was asked.
    fn run(&self, step: &Asking, env: &[(&str, &str)]) -> (Outputs, Option<String>) {
        let path = std::env::var("PATH").expect("a PATH");
        let written = self.0.path().join("outputs");
        fs::write(&written, "").expect("the file");
        let mut bash = self.command("bash", &["-e", "-c", &step.script]);
        bash.env("PATH", format!("{}/bin:{path}", self.0.path().display()))
            .env("ANSWER", ANSWER)
            .env("GITHUB_EVENT_NAME", "pull_request")
            .env("GITHUB_OUTPUT", &written);
        for (name, value) in &step.env {
            let value = value
                .replace("${{ inputs.all }}", "")
                .replace("${{ github.event.repository.default_branch }}", "main");
            assert!(!value.contains("${{"), "{}: {name}: {value}", step.workflow);
            bash.env(name, value);
        }
        let output = bash.envs(env.iter().copied()).output().expect("bash runs");
        assert!(output.status.success(), "{}: {output:?}", step.workflow);
        let asked = fs::read_to_string(self.0.path().join("asked"));
        (
            outputs_of(&fs::read_to_string(written).expect("the outputs")),
            asked.ok().map(|asked| asked.trim_end().to_owned()),
        )
    }
}

/// Checks that `step` calls for everything, without a word from xtask, for a
/// change to `path`, with `env` in its environment.
fn is_checked_by_everything(step: &Asking, path: &str, env: &[(&str, &str)]) {
    let (outputs, asked) = Repository::changing(path, step).run(step, env);
    let case = format!("{}: {path}, {env:?}", step.workflow);
    assert_eq!(asked, None, "{case}: xtask was asked");
    assert_eq!(outputs, everything(step), "{case}");
}

#[test]
fn a_change_to_what_xtask_is_built_from_is_checked_by_everything() {
    for step in asking() {
        for path in XTASK {
            is_checked_by_everything(&step, path, &[]);
        }
    }
}

#[test]
fn a_change_that_leaves_xtask_alone_is_checked_as_xtask_says() {
    for step in asking() {
        for path in OTHERS {
            let (outputs, asked) = Repository::changing(path, &step).run(&step, &[]);
            let case = format!("{}: {path}", step.workflow);
            let base = if step.env["BASE"].starts_with("origin/") {
                "origin/main"
            } else {
                "HEAD^1"
            };
            let asked = asked.unwrap_or_else(|| panic!("{case}: xtask was not asked"));
            let (command, expected) = if step.read.contains("server") {
                (
                    format!("--locked xtask affected --base {base}"),
                    "server=false",
                )
            } else {
                (
                    format!("--locked xtask affected --base {base} --github"),
                    ANSWER,
                )
            };
            assert_eq!(asked, command, "{case}");
            assert_eq!(outputs, outputs_of(expected), "{case}");
        }
    }
}

#[test]
fn a_run_of_everything_asks_nothing() {
    for step in asking() {
        // ci.yml's, and DAST's on main.
        let env = [("ALL", "true"), ("GITHUB_EVENT_NAME", "push")];
        is_checked_by_everything(&step, "server/src/main.rs", &env);
    }
}

#[test]
fn a_change_that_cannot_be_compared_is_checked_by_everything() {
    for step in asking() {
        is_checked_by_everything(&step, "server/src/main.rs", &[("BASE", "origin/gone")]);
    }
}

/// A cache that an earlier push of the same branch saved could hold an xtask
/// that says what that push's author wants.
#[test]
fn the_job_that_asks_xtask_restores_nothing() {
    for step in asking() {
        for action in &step.actions {
            assert!(
                ["actions/checkout@", "dtolnay/rust-toolchain@"]
                    .iter()
                    .any(|known| action.starts_with(known)),
                "{}: the job that asks xtask runs {action}. What it runs before must leave \
                 nothing that a change could have written, such as a cache of what xtask is \
                 compiled from (ADR 0141).",
                step.workflow
            );
        }
        assert!(!step.actions.is_empty(), "{}", step.workflow);
    }
}
