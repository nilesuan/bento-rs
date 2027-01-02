//! `cargo xtask check`: makes the checks that CI would make of a change, and
//! names each one that it could not
//! ([ADR 0233](../../docs/adr/0233-check-a-change-with-one-command.md)).
//!
//! [`CHECKS`] lists what it makes, each with CI's own command for it, and
//! [`LEFT`] what it leaves to CI, with the reason. A test compares the two
//! lists with the workflows, and with those of a new project, so that a check
//! which CI alone has fails that test.
//!
//! It asks [`crate::affected`] what the change can affect, and checks those packages
//! as they are in the working tree, committed or not. CI asks nobody where a
//! change touches what xtask is built from, since such a change could have it
//! answer anything (ADR 0141), and checks every package. Whoever runs this
//! command has their own code answer.
//!
//! A check that needs a tool which Cargo does not bring runs where that tool
//! is, at the version that the workflows name. One that needs a service runs
//! where the service is. What could not run fails nothing: CI makes it.

mod change;
mod ci;
mod line;
mod plans;
mod report;
mod script;
mod tool;

use std::{
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

use self::{change::Change, line::Line, report::Row};

/// How `cargo xtask check` was asked for.
#[derive(Debug, Default, Clone, Copy)]
pub struct Options<'a> {
    /// The branch that releases are built from, if not [`MAIN`].
    pub base: Option<&'a str>,
    /// Checks everything, whatever changed.
    pub all: bool,
    /// Formats the code and writes the snapshots before it checks.
    pub fix: bool,
    /// Says what it would run, and runs none of it.
    pub list: bool,
}

/// The branch that releases are built from, which CI compares each change with,
/// one that is stacked on another too (ADR 0027).
const MAIN: &str = "origin/main";

/// A check that this command makes.
struct Check {
    /// What the report calls it: as CI's job, where the job makes no other.
    name: &'static str,
    /// CI's commands for it, here and in a new project, as [`ci`] reads them.
    /// The first is the one that runs.
    ci: &'static [&'static str],
    /// How it is made, or `None` where CI does not make it of the change.
    plan: fn(&Change, &Check) -> Option<Plan>,
}

/// How a check is made of a change.
#[derive(Debug, PartialEq, Eq)]
enum Plan {
    /// With each of these commands, in turn.
    Run(Vec<Line>),
    /// With these, which leave out a part that cannot be made here.
    Part(Vec<Line>, Missing),
    /// Not at all.
    Not(Missing),
}

impl Plan {
    /// The same, with `edit` made of each command.
    fn each(mut self, edit: impl Fn(&mut Line)) -> Self {
        if let Self::Run(lines) | Self::Part(lines, _) = &mut self {
            lines.iter_mut().for_each(edit);
        }
        self
    }

    /// The same, for a check that leaves out what `missing` says.
    fn without(self, missing: Missing) -> Self {
        match self {
            Self::Run(lines) => Self::Part(lines, missing),
            Self::Part(lines, other) => {
                let takes: Vec<String> =
                    [other.takes, missing.takes].into_iter().flatten().collect();
                let both = Missing {
                    why: format!("{}; nor {}", other.why, missing.why),
                    takes: (!takes.is_empty()).then(|| takes.join("; ")),
                };
                Self::Part(lines, both)
            }
            Self::Not(_) => self,
        }
    }
}

/// Why a check, or a part of one, is not made here.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Missing {
    why: String,
    /// What it takes to make it here, if it can be.
    takes: Option<String>,
}

impl Missing {
    fn here(why: impl Into<String>, takes: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            takes: Some(takes.into()),
        }
    }

    /// What only CI can do.
    fn in_ci(why: impl Into<String>) -> Self {
        Self {
            why: why.into(),
            takes: None,
        }
    }
}

/// What this command makes, in this order: first what takes seconds.
const CHECKS: &[Check] = &[
    Check {
        name: "Format",
        ci: &["cargo fmt --all --check"],
        plan: plans::as_ci_does,
    },
    Check {
        name: "Migrations",
        ci: &[
            "cargo xtask migrations --base <base>",
            "cargo xtask migrations --all",
        ],
        plan: plans::migrations,
    },
    Check {
        name: "Unused dependencies",
        ci: &["cargo-machete"],
        plan: plans::unused_dependencies,
    },
    Check {
        name: "Dependencies",
        ci: &["cargo deny --locked check"],
        plan: plans::dependencies,
    },
    Check {
        name: "Workflow lint",
        ci: &["docker://rhysd/actionlint -color"],
        plan: plans::workflow_lint,
    },
    Check {
        name: "Workflow security",
        ci: &["docker://ghcr.io/zizmorcore/zizmor --min-severity low ."],
        plan: plans::workflow_security,
    },
    Check {
        name: "Code patterns",
        ci: &[
            "ast-grep test --skip-snapshot-tests",
            "ast-grep scan",
            // The same, in the words of GitHub's annotations.
            "ast-grep scan --format github",
        ],
        plan: plans::code_patterns,
    },
    Check {
        name: "Secrets",
        ci: &[
            "docker://ghcr.io/betterleaks/betterleaks git . --config .github/betterleaks.toml \
             --log-opts=HEAD --redact --no-banner --verbose",
        ],
        plan: plans::secrets,
    },
    Check {
        name: "REST compatibility",
        ci: &[
            "oasdiff breaking base.json \"$GITHUB_WORKSPACE/server/openapi.json\" --fail-on ERR \
             --severity-levels \"$GITHUB_WORKSPACE/server/openapi-levels.txt\" --err-ignore \
             \"$GITHUB_WORKSPACE/server/openapi-breaking.md\" --allow-external-refs=false",
        ],
        plan: plans::rest_compatibility,
    },
    Check {
        name: "GraphQL compatibility",
        ci: &["cargo xtask graphql-compatibility --base <base>"],
        plan: plans::graphql_compatibility,
    },
    Check {
        name: "Lint",
        ci: &["cargo clippy <packages> --all-targets --locked -- -D warnings"],
        plan: plans::as_ci_does,
    },
    Check {
        name: "Tests without services",
        ci: &[
            "cargo test <packages> --locked",
            // With those that need a service, which are a check of their own.
            "cargo test <packages> --locked -- --include-ignored",
        ],
        plan: plans::tests,
    },
    Check {
        name: "Names of other tests",
        ci: &["cargo xtask integrations --check <packages> --locked"],
        plan: plans::names_of_other_tests,
    },
    Check {
        name: "Doc warnings",
        ci: &["cargo doc <packages> --no-deps --document-private-items --locked"],
        plan: plans::doc_warnings,
    },
    Check {
        name: "Proofs",
        ci: &["cargo xtask prove <packages>", "cargo xtask prove"],
        plan: plans::proofs,
    },
    Check {
        name: "Integration tests",
        ci: &["cargo test <packages> --locked -- --ignored \"${tests[@]}\""],
        plan: plans::integration_tests,
    },
    Check {
        name: "API journeys",
        ci: &["cargo xtask journeys"],
        plan: plans::journeys,
    },
    Check {
        name: "Minimum Rust version",
        ci: &["cargo +\"$MSRV\" check <packages> --all-targets --locked"],
        plan: plans::minimum_rust_version,
    },
];

/// What CI makes of a change, and this command does not.
struct Left {
    /// The workflow that has it: another may have a job of the same name.
    workflow: &'static str,
    /// The job, as the workflow names it.
    job: &'static str,
    /// The step, where this command makes the job's other checks.
    step: Option<&'static str>,
    /// Whether CI makes it of this change, as far as this command can tell.
    called_for: fn(&Change) -> bool,
    /// What it does, and so why it is left to CI.
    why: &'static str,
}

/// What CI alone does. To leave a new job to it, add a line here.
const LEFT: &[Left] = &[
    left(
        "pull-request.yml",
        "Docker image",
        |it| it.affected.image,
        "builds the image, starts it and scans it",
    ),
    // A new project's.
    left(
        "ci.yml",
        "Image",
        |it| it.affected.image,
        "builds the image and starts it",
    ),
    left(
        "pull-request.yml",
        "Fuzzing",
        |it| it.affected.fuzz,
        "runs the fuzz targets for five minutes",
    ),
    left(
        "pull-request.yml",
        "New project",
        |it| it.own && it.affected.project,
        "makes two projects on Bento, and builds and tries them",
    ),
    step(
        "commit.yml",
        "Format and lint",
        "Check a renamed copy",
        |it| it.own && it.any().is_some(),
        "compiles the affected packages once more, under another name",
    ),
    step(
        "commit.yml",
        "Tests without services",
        "Try the module generators",
        |it| it.own && it.affected.generators,
        "writes a module, and compiles and tests it",
    ),
    left(
        "codeql.yml",
        "Analyze (rust)",
        |_| true,
        "has CodeQL follow what a request holds through the code",
    ),
    left(
        "codeql.yml",
        "Analyze (actions)",
        |_| true,
        "has CodeQL read the workflows",
    ),
    left(
        "dast.yml",
        "DAST",
        |it| {
            it.ci_checks_all
                || it.affected.packages.contains("server")
                || it.touches(".github/dast")
        },
        "sends a running server requests that it makes up",
    ),
    left(
        "load.yml",
        "Load",
        |it| it.touches("load-tests") || it.touches(".github/workflows/load.yml"),
        "measures this commit under load, beside the last release",
    ),
    left(
        "mutants.yml",
        "Mutants of the change",
        |it| {
            let rust = |file: &PathBuf| file.extension().is_some_and(|it| it == "rs");
            it.files.iter().any(rust) || it.touches(".github/workflows/mutants.yml")
        },
        "says which edits of the change no test catches, and never fails",
    ),
    // These choose what the others do, or say how they ended.
    left(
        "commit.yml",
        "What changed",
        |_| false,
        "asks `cargo xtask affected`, as this command does",
    ),
    left(
        "pull-request.yml",
        "What the pull request changes",
        |_| false,
        "asks `cargo xtask affected` too",
    ),
    left(
        "dast.yml",
        "DAST scope",
        |_| false,
        "asks it whether DAST has anything to do",
    ),
    left(
        "codeql.yml",
        "Upload (rust)",
        |_| false,
        "hands on what Analyze (rust) found",
    ),
    left(
        "fork.yml",
        "${{ matrix.check }}",
        |_| false,
        "says how the checks of a fork's pull request ended",
    ),
    left(
        "claude-code-review.yml",
        "check",
        |_| false,
        "says whether a review is due",
    ),
    left(
        "claude-code-review.yml",
        "claude-review",
        |_| false,
        "reviews the pull request",
    ),
];

/// A job that CI alone does.
const fn left(
    workflow: &'static str,
    job: &'static str,
    called_for: fn(&Change) -> bool,
    why: &'static str,
) -> Left {
    Left {
        workflow,
        job,
        step: None,
        called_for,
        why,
    }
}

/// A step that CI alone does, of a job whose other checks this command makes.
const fn step(
    workflow: &'static str,
    job: &'static str,
    step: &'static str,
    called_for: fn(&Change) -> bool,
    why: &'static str,
) -> Left {
    Left {
        workflow,
        job,
        step: Some(step),
        called_for,
        why,
    }
}

/// Files that say what the code does, which the tests compare with it, and
/// which `--fix` has those tests write anew.
struct Snapshots {
    /// What the report calls writing them.
    name: &'static str,
    /// The package that they belong to.
    package: &'static str,
    files: &'static [&'static str],
    /// The service that writing them takes, if it takes one.
    service: Option<&'static str>,
    /// What writes them, with `UPDATE_SNAPSHOTS=1`.
    command: &'static str,
}

const SNAPSHOTS: &[Snapshots] = &[
    Snapshots {
        name: "Write the API",
        package: "server",
        files: &[
            "server/built-ins.json",
            "server/openapi.json",
            "server/schema.graphql",
        ],
        service: None,
        command: "cargo test -p server --test api --locked -- schema openapi built_ins",
    },
    Snapshots {
        name: "Write the query counts",
        package: "server",
        files: &["server/queries.txt"],
        service: Some("postgres"),
        command: "cargo test -p server --test api --locked -- --ignored queries",
    },
];

/// Makes the checks that `options` ask for of the workspace at `root`, prints
/// how each went, and says whether all that ran passed.
///
/// It goes on once one has failed, so that one run shows everything.
pub fn run(root: &Path, options: &Options) -> Result<bool, String> {
    let change = Change::new(root, options)?;
    println!("{}", report::summary(&change));
    if !change.all && change.files.is_empty() {
        return Ok(true);
    }
    if !options.list {
        println!();
    }

    let snapshots = held(&change);
    let fixes = if options.fix {
        fixes(&change)
    } else {
        Vec::new()
    };
    let checks = CHECKS
        .iter()
        .filter_map(|check| Some((check.name, (check.plan)(&change, check)?)));
    let rows: Vec<Row> = fixes
        .into_iter()
        .chain(checks)
        .map(|(name, plan)| row(&change, name, plan, options.list))
        .collect();
    let written: Vec<&str> = held(&change)
        .into_iter()
        .zip(snapshots)
        .filter(|(now, before)| now != before)
        .map(|((file, _), _)| file)
        .collect();

    println!("{}", report::report(&change, &rows, &written, options.list));
    Ok(rows.iter().all(|row| row.passed))
}

/// Runs what `plan` has for the check called `name`, or only `lists` it.
fn row(change: &Change, name: &'static str, plan: Plan, lists: bool) -> Row {
    let (lines, missing) = match plan {
        Plan::Run(lines) => (lines, None),
        Plan::Part(lines, missing) => (lines, Some(missing)),
        Plan::Not(missing) => (Vec::new(), Some(missing)),
    };
    let started = Instant::now();
    let packages = change.packages_shown();
    let commands: Vec<String> = lines.iter().map(|line| line.shown(&packages)).collect();
    let mut passed = true;
    for (line, shown) in lines.iter().zip(&commands).filter(|_| !lists) {
        println!("{name}: {shown}");
        let command = line.command(change.root, &change.affected.cargo_args());
        let (succeeded, wrote) =
            line::run(command).unwrap_or_else(|err| (false, format!("could not run it: {err}")));
        if !succeeded {
            let wrote = line::without_what_passed(&wrote);
            println!("\n{}\n{name} FAILED\n", wrote.trim_end());
            passed = false;
        }
    }
    Row {
        name,
        commands,
        passed,
        missing,
        took: started.elapsed(),
    }
}

/// What `--fix` runs before the checks: it formats the code, and writes the
/// snapshots of what the change affects.
fn fixes(change: &Change) -> Vec<(&'static str, Plan)> {
    let mut fixes = vec![(
        "Write the format",
        Plan::Run(vec![Line::new(["cargo", "fmt", "--all"])]),
    )];
    for snapshots in SNAPSHOTS {
        if !change.affected.packages.contains(snapshots.package) {
            continue;
        }
        let missing = snapshots
            .service
            .and_then(|service| plans::lacks_service(change.root, service));
        let plan = missing.map_or_else(
            || {
                let mut line = Line::new(snapshots.command.split(' '));
                line.env.push(("UPDATE_SNAPSHOTS", "1"));
                Plan::Run(vec![line])
            },
            Plan::Not,
        );
        fixes.push((snapshots.name, plan));
    }
    fixes
}

/// The files of [`SNAPSHOTS`], with what each holds now.
fn held(change: &Change) -> Vec<(&'static str, Option<Vec<u8>>)> {
    SNAPSHOTS
        .iter()
        .flat_map(|snapshots| snapshots.files)
        .map(|file| (*file, fs::read(change.root.join(file)).ok()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        ci::Ci,
        tool::{ACTIONLINT, AST_GREP, BETTERLEAKS, DENY, MACHETE, OASDIFF, ZIZMOR},
        *,
    };
    use crate::workspace_root;

    /// The CI of this repository, and that of a project which it makes, where
    /// it makes any.
    fn both() -> Vec<Ci> {
        let root = workspace_root();
        let mut both = vec![Ci::read(&root)];
        let template = "cargo-bento/template/.github/workflows/ci.yml.tmpl";
        if let Ok(text) = fs::read_to_string(root.join(template)) {
            // `{{action actions/checkout}}` stands for the action, with a
            // commit of it.
            let text = text.replace("{{action ", "").replace("}}", "");
            both.push(Ci::of(&[("ci.yml".to_owned(), text)]));
        }
        both
    }

    #[test]
    fn what_ci_runs_for_a_change_is_made_here_or_left_to_it() {
        for ci in both() {
            let strangers = report::strangers(&ci);
            assert!(
                strangers.is_empty(),
                "\n\nCI checks a change with what `cargo xtask check` does not know:\n\n- {}\n\n\
                 Have it make the check, with a line in CHECKS of xtask/src/check.rs, or leave it \
                 to CI, with one in LEFT that says why.\n",
                strangers.join("\n- ")
            );
        }
    }

    /// A check that CI makes no more, or makes otherwise, would pass here and
    /// mean nothing.
    #[test]
    fn what_is_listed_is_what_ci_runs() {
        // A project may have taken a job out.
        if !crate::rename::is_the_original(&workspace_root()) {
            return;
        }
        let both = both();
        for check in CHECKS {
            for command in check.ci {
                assert!(
                    both.iter().any(|ci| ci.commands().any(|it| it == *command)),
                    "CHECKS of xtask/src/check.rs has `{command}` for {}, which CI does not run \
                     for a change: have it as CI does, or take it out",
                    check.name
                );
            }
        }
        for left in LEFT {
            assert!(
                both.iter().any(|ci| left.is_in(ci)),
                "LEFT of xtask/src/check.rs has {}{}, which CI does not: take it out, or name it \
                 as the workflow does",
                left.job,
                left.step
                    .map(|step| format!(", {step}"))
                    .unwrap_or_default()
            );
        }
    }

    /// What this command says of the CI that has `jobs` too, besides what it
    /// says of this repository's.
    fn says_of(jobs: &str) -> Vec<String> {
        let workflow = format!("on: pull_request\njobs:\n{jobs}");
        report::strangers(&Ci::of(&[("mine.yml".to_owned(), workflow)]))
    }

    #[test]
    fn a_job_that_ci_alone_has_is_found() {
        let steps = "    steps:\n      - uses: actions/checkout@v7\n      - uses: acme/load@v1\n      \
                     - run: k6 run load.js\n";
        assert_eq!(
            says_of(&format!("  load:\n    name: Load test\n{steps}")),
            [
                "Load test, in mine.yml: acme/load",
                "Load test, in mine.yml: k6 run load.js"
            ]
        );
        // One that only has the name of a job which is left to CI.
        assert_eq!(
            says_of(&format!("  check:\n{steps}")),
            [
                "check, in mine.yml: acme/load",
                "check, in mine.yml: k6 run load.js"
            ]
        );
        assert_eq!(
            says_of("  scan:\n    uses: acme/ci/.github/workflows/scan.yml@0a1b\n"),
            ["acme/ci/.github/workflows/scan.yml@0a1b, in mine.yml: \
                 acme/ci/.github/workflows/scan.yml"]
        );
    }

    /// What it cannot tell is not passed over either.
    #[test]
    fn a_job_whose_checks_cannot_be_read_is_named() {
        let cannot = "a job whose checks `cargo xtask check` cannot read";
        assert_eq!(
            says_of("  size:\n    steps:\n      - run: '[ -s server/openapi.json ]'\n"),
            [format!("size, in mine.yml: {cannot}")]
        );
        assert_eq!(
            says_of("  matrix:\n    runs-on: ubuntu-latest\n"),
            [format!("matrix, in mine.yml: {cannot}")]
        );
    }

    #[test]
    fn each_tool_has_the_version_that_a_workflow_names() {
        if !crate::rename::is_the_original(&workspace_root()) {
            return;
        }
        let ci = Ci::read(&workspace_root());
        for tool in [
            MACHETE,
            DENY,
            ACTIONLINT,
            ZIZMOR,
            AST_GREP,
            BETTERLEAKS,
            OASDIFF,
        ] {
            let pinned = ci.tool(tool.name);
            assert!(
                pinned.is_some_and(|it| it.version.split('.').count() == 3),
                "no workflow says which {} it runs",
                tool.name
            );
        }
    }
}
