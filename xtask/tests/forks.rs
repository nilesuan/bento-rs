//! What a pull request from a fork gets. No push starts `commit.yml` and
//! `secrets.yml` for it, and `main` requires their checks. So `fork.yml` calls
//! both, and reports how each of their jobs ended under the job's own name
//! ([ADR 0210](../../docs/adr/0210-report-the-checks-of-a-push-on-a-forks-pull-request.md)).
//!
//! These tests hold its list to the jobs of the two workflows, run the script
//! that reports as GitHub does, and see that nothing that is skipped, as all of
//! it is for a branch of this repository, has the name of a check that `main`
//! requires: a skipped check counts as passed.
//!
//! `main` requires CodeQL's results too, which `codeql.yml` gives
//! ([ADR 0211](../../docs/adr/0211-run-codeql-from-a-workflow.md)).
#![cfg(unix)]
// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

mod workflows;

use std::{
    collections::{BTreeMap, BTreeSet},
    process::{Command, Output},
};

use workflows::{block, entry, indentation, workflows};

/// The workflow for a fork's pull request.
const FORK: &str = "fork.yml";

/// The workflow that checks each push to `main`. It calls each one whose jobs
/// `main` requires as checks.
const MAIN: &str = "ci.yml";

/// The workflow that runs CodeQL.
const CODEQL: &str = "codeql.yml";

/// The inputs of CodeQL's actions there. Others, such as `config` and
/// `skip-queries`, can leave files or queries out of a scan.
const CODEQL_INPUTS: &str = "tools languages build-mode queries output upload category sarif_file";

/// The one condition in it: a private repository may have no code scanning.
const IN_A_PUBLIC_REPOSITORY: &str = "${{ github.event.repository.visibility == 'public' }}";

/// Whether the pull request is a fork's, for the jobs that call the others.
const FROM_A_FORK: &str = "github.event.pull_request.head.repo.full_name != github.repository";

/// When the job that reports runs: however the two calls ended, but for a
/// branch of this repository, where they are skipped, and not once someone has
/// stopped the run.
const REPORTS: &str = "${{ !cancelled() && needs.commit.result != 'skipped' }}";

/// The only `if:` of a job that `fork.yml` reports. Skipped, the job counts as
/// passed, so it is skipped for this reason alone: there is nothing to check.
const SOMETHING_TO_CHECK: &str = "needs.changes.outputs.packages != ''";

/// A job of a workflow, as it is written.
struct Job {
    id: String,
    /// Its own keys, with what stands beside each.
    keys: BTreeMap<String, String>,
    text: String,
}

impl Job {
    /// Its name, as written, which is also that of its check: its id without
    /// one.
    fn name(&self) -> &str {
        self.keys.get("name").unwrap_or(&self.id)
    }

    /// What it calls, if it calls a workflow of this repository.
    fn calls(&self) -> Option<&str> {
        let path = self.keys.get("uses")?.split(" #").next()?;
        path.strip_prefix("./.github/workflows/")
    }

    /// The lines below its line that starts with `key`.
    fn below(&self, key: &str) -> String {
        let lines: Vec<&str> = self.text.lines().collect();
        let mut starts = (0..lines.len()).filter(|&at| lines[at].trim() == key);
        let at = starts.next().unwrap_or_else(|| panic!("no `{key}`"));
        assert_eq!(starts.next(), None, "a second `{key}`");
        block(&lines, at)
    }
}

/// The jobs of the workflow `text`.
fn jobs(text: &str) -> Vec<Job> {
    let mut found: Vec<Job> = Vec::new();
    for line in text.lines().skip_while(|line| *line != "jobs:").skip(1) {
        let key = entry(line);
        if let Some((2, id, _)) = key {
            found.push(Job {
                id: id.to_owned(),
                keys: BTreeMap::new(),
                text: String::new(),
            });
        } else if let Some(job) = found.last_mut() {
            if let Some((4, key, _)) = key {
                // As it is written, quotes and all.
                let value = line.split_once(':').map_or("", |(_, value)| value.trim());
                job.keys.insert(key.to_owned(), value.to_owned());
            }
            job.text.push_str(line);
            job.text.push('\n');
        }
    }
    found
}

/// The jobs of `fork.yml`: the calls, by their ids, and the one that reports.
/// A project that takes no pull request from a fork may do without it.
fn fork() -> Option<(BTreeMap<String, Job>, Job)> {
    let text = workflows().remove(FORK)?;
    let (mut calls, mut others) = (BTreeMap::new(), Vec::new());
    for job in jobs(&text) {
        if job.calls().is_some() {
            calls.insert(job.id.clone(), job);
        } else {
            others.push(job);
        }
    }
    let reports = others.pop().expect("the job that reports");
    assert!(others.is_empty(), "{FORK}: a second job with steps");
    Some((calls, reports))
}

/// The jobs of the workflow that `call` calls.
fn called(call: &Job) -> Vec<Job> {
    let name = call.calls().expect("a call");
    let text = workflows().remove(name).unwrap_or_else(|| panic!("{name}"));
    jobs(&text)
}

/// Each check that `main` requires has the name of a job of a workflow that
/// `ci.yml` calls: the workflow of each such name. A job of `ci.yml`'s own, as
/// a project may add, runs on no pull request, so `main` can't require it.
fn required() -> BTreeMap<String, String> {
    let workflows = workflows();
    let main = workflows.get(MAIN).map(|text| jobs(text));
    main.unwrap_or_default()
        .iter()
        .filter_map(Job::calls)
        .flat_map(|name| {
            jobs(&workflows[name])
                .into_iter()
                .map(|job| (job.name().to_owned(), name.to_owned()))
        })
        .collect()
}

#[test]
fn each_check_of_a_push_is_reported_for_a_fork() {
    let Some((calls, reports)) = fork() else {
        return;
    };
    let listed = reports.below("include:");
    let listed: BTreeSet<[String; 3]> = listed
        .lines()
        .map(|line| {
            line.strip_prefix("- { check: ")
                .and_then(|line| line.strip_suffix(" }"))
                .and_then(|line| {
                    let (check, line) = line.split_once(", call: ")?;
                    let (call, job) = line.split_once(", job: ")?;
                    Some([check, call, job].map(ToOwned::to_owned))
                })
                .unwrap_or_else(|| panic!("{FORK}: this test does not read `{line}`"))
        })
        .collect();
    let expected: BTreeSet<[String; 3]> = calls
        .iter()
        .flat_map(|(call, workflow)| {
            called(workflow)
                .into_iter()
                .map(|job| [job.name().to_owned(), call.clone(), job.id])
        })
        .collect();
    assert_eq!(
        listed, expected,
        "{FORK} must list each job of the workflows that it calls, with its name, which `main` \
         requires (ADR 0210)."
    );
}

/// The workflows that a push starts are those that `fork.yml` has to call.
#[test]
fn each_workflow_of_a_push_is_called_for_a_fork() {
    let Some((calls, _)) = fork() else { return };
    let called: BTreeSet<&str> = calls.values().filter_map(Job::calls).collect();
    let workflows = workflows();
    let required = required();
    let pushed: BTreeSet<&str> = required
        .values()
        .map(String::as_str)
        .filter(|name| workflows[*name].contains("\n  push:\n    branches-ignore: [main]\n"))
        .collect();
    assert_eq!(called, pushed);
}

/// What `fork.yml` reads of a job is its result. It is `success` where the job
/// may fail, `continue-on-error`, and one for all the checks of a matrix. A job
/// that is skipped for any other reason than having nothing to check would
/// pass here. And one that asks for more than the workflow's token would stop
/// the whole run, since a fork's can only read.
#[test]
fn the_result_of_each_job_says_what_its_check_says() {
    let Some((calls, _)) = fork() else { return };
    for call in calls.values() {
        let workflow = call.calls().expect("a call");
        let text = &workflows()[workflow];
        assert!(
            text.contains("\n    outputs:\n      jobs:\n")
                && text.contains("\n        value: ${{ toJSON(jobs) }}\n"),
            "{workflow} must give {FORK} its jobs' results, as the output `jobs` (ADR 0210)."
        );
        for job in called(call) {
            for (key, value) in &job.keys {
                let known = match key.as_str() {
                    "env" | "name" | "needs" | "outputs" | "runs-on" | "steps"
                    | "timeout-minutes" => true,
                    "if" => value == SOMETHING_TO_CHECK,
                    _ => false,
                };
                assert!(
                    known,
                    "{workflow}: {}: `{key}: {value}`: {FORK} reports the job's result. See that \
                     it still says what the job's own check says, then add it here (ADR 0210).",
                    job.id
                );
            }
        }
    }
}

#[test]
fn a_branch_of_this_repository_gets_no_second_check() {
    let Some((calls, reports)) = fork() else {
        return;
    };
    for (id, call) in &calls {
        assert_eq!(call.keys["if"], FROM_A_FORK, "{id}");
    }
    let names: Vec<&str> = calls.values().map(Job::name).collect();
    assert_eq!(names, ["Commit checks", "Secret checks"]);
    assert_eq!(reports.keys["if"], REPORTS);
    let needs = calls.keys().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(reports.keys["needs"], format!("[{}]", needs.join(", ")));
    // While it is skipped, GitHub shows the expression itself: `matrix.check`.
    assert_eq!(reports.name(), "${{ matrix.check }}");
}

/// A push that replaces the commits of a pull request leaves them public, so
/// each push's scan for secrets reads its commits to the end (ADR 0061).
#[test]
fn no_push_stops_a_scan_for_secrets() {
    let Some((calls, _)) = fork() else { return };
    let stopped = calls
        .iter()
        .filter(|(_, call)| call.keys.contains_key("concurrency"))
        .map(|(id, _)| id.as_str());
    assert!(stopped.eq(["commit"]), "only the commit checks may be");
    let text = &workflows()[FORK];
    assert!(!text.contains("\nconcurrency:"), "{FORK} stops as a whole");
}

/// The ruleset of `main` knows a check by its name alone, and takes a skipped
/// one for one that passed.
#[test]
fn each_required_check_has_the_name_of_one_job() {
    let mut named: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (workflow, text) in workflows() {
        for job in jobs(&text) {
            let jobs = named.entry(job.name().to_owned()).or_default();
            jobs.push(format!("{} of {workflow}", job.id));
        }
    }
    for name in required().keys() {
        let jobs = &named[name];
        assert_eq!(
            jobs.len(),
            1,
            "{jobs:?} all have the name `{name}`. `main` requires that check by its name alone, \
             so one of them could stand in for another that failed: give each a name of its own \
             (ADR 0045)."
        );
    }
}

/// Nobody here sees that a fork's is left out: its CodeQL check never comes.
#[test]
fn codeql_scans_each_pull_request_into_main_whoever_opened_it() {
    let Some(text) = workflows().remove(CODEQL) else {
        return;
    };
    let lines: Vec<&str> = text.lines().collect();
    let on = lines.iter().position(|line| *line == "on:");
    assert_eq!(
        block(&lines, on.expect("`on:`")).trim_end(),
        "push:\n  branches: [main]\npull_request:\n  branches: [main]",
        "{CODEQL} must scan every pull request into `main`, and `main` itself, with which GitHub \
         compares it (ADR 0211)."
    );
    let conditions = lines.iter().filter_map(|line| entry(line));
    for (_, _, condition) in conditions.filter(|(_, key, _)| *key == "if") {
        assert_eq!(
            condition, IN_A_PUBLIC_REPOSITORY,
            "{CODEQL}: see that this leaves out no pull request, a fork's least of all, then add \
             it here (ADR 0211)."
        );
    }
}

/// A scan of less, or with fewer queries, finds less, and nothing says so.
#[test]
fn codeql_scans_the_workflows_and_the_rust_code_with_its_extended_queries() {
    let Some(text) = workflows().remove(CODEQL) else {
        return;
    };
    let all = |wanted: &str| -> Vec<&str> {
        let entries = text.lines().filter_map(entry);
        let wanted = entries.filter(|(_, key, _)| *key == wanted);
        wanted.map(|(_, _, value)| value).collect()
    };
    let languages = all("languages");
    assert!(
        ["actions", "rust"].iter().all(|it| languages.contains(it)),
        "{CODEQL} must scan the workflows and the Rust code (ADR 0211), not {languages:?} alone."
    );
    assert_eq!(
        all("queries"),
        vec!["security-extended"; languages.len()],
        "{CODEQL}: each scan runs the extended query suite (ADR 0064)."
    );
    let categories: Vec<String> = languages.iter().map(|it| format!("codeql/{it}")).collect();
    assert_eq!(
        all("category"),
        categories,
        "{CODEQL}: each scan has a category of its own, and keeps it. GitHub looks for each that \
         `main` had on every pull request, so a new name would hold them all until an admin had \
         deleted the old one's analyses, and every dismissed alert with them (ADR 0212)."
    );
}

#[test]
fn codeql_leaves_nothing_out_of_its_scans() {
    let Some(text) = workflows().remove(CODEQL) else {
        return;
    };
    let lines: Vec<&str> = text.lines().collect();
    for with in (1..lines.len()).filter(|&at| lines[at - 1].contains("/codeql-action/")) {
        let inputs = block(&lines, with);
        let mut inputs = inputs.lines().filter_map(entry).map(|(_, key, _)| key);
        assert_eq!(lines[with].trim(), "with:", "{CODEQL}: {}", lines[with - 1]);
        assert_eq!(
            inputs.find(|input| !CODEQL_INPUTS.split(' ').any(|known| known == *input)),
            None,
            "{CODEQL}: see that this input leaves nothing out, then add it here (ADR 0211)."
        );
    }
}

/// To read the Rust code, CodeQL runs what each crate brings. That gets no
/// token that can change an alert, and what it leaves is checked. A job that
/// has the token says nothing but what is listed here, so that whoever adds to
/// it, such as a `container`, sees this first.
#[test]
fn the_token_that_uploads_for_codeql_is_beside_no_crates_code() {
    // CodeQL only reads the files of these. To read another language, it may
    // run what the code brings, such as a crate's build script.
    const ONLY_READ: [&str; 4] = ["actions", "javascript-typescript", "python", "ruby"];
    const CHECK: &str = r#"jq -e -s '[.[].runs[] | [.tool.driver.name, has("automationDetails")]] == [["CodeQL", false]]'"#;
    const KEYS: &str = "name if needs runs-on timeout-minutes permissions contents actions \
                        security-events steps with persist-credentials path";
    let Some(text) = workflows().remove(CODEQL) else {
        return;
    };
    let entries = |text: &str| -> Vec<(String, String)> {
        let found = text.lines().filter_map(|it| entry(it.split(" #").next()?));
        found
            .map(|(_, key, value)| (key.to_owned(), value.to_owned()))
            .collect()
    };
    let writes = |text: &str| entries(text).iter().any(|it| it.1.contains("write"));
    let (top, _) = text.split_once("\njobs:\n").expect("`jobs:`");
    assert!(
        top.contains("\npermissions:\n") && !writes(top),
        "{CODEQL}: a job that writes asks for it itself."
    );
    let mut uploads = 0;
    for job in jobs(&text) {
        let (name, steps) = (job.name(), &job.text);
        let value = |key: &str| entries(steps).into_iter().find(|it| it.0 == key);
        let only_reads = value("languages").is_some_and(|it| ONLY_READ.contains(&it.1.as_str()));
        if steps.contains("github/codeql-action/init@") && !only_reads {
            assert!(
                !writes(steps) && value("upload").is_some_and(|it| it.1 == "never"),
                "{CODEQL}: `{name}` runs what the code brings, such as each crate's build script, \
                 so its token only reads, and another job uploads (ADR 0211)."
            );
        }
        if !writes(steps) {
            continue;
        }
        let results = value("sarif_file").map(|it| format!("{CHECK} {}", it.1));
        let mut checked = false;
        for line in steps.lines().map(str::trim) {
            let known = match entry(line.split(" #").next().unwrap_or(line)) {
                _ if line.is_empty() || line.starts_with('#') => true,
                Some((_, "run", script)) => {
                    checked = results.as_deref() == Some(script);
                    checked
                }
                Some((_, "sarif_file", _)) => {
                    uploads += 1;
                    checked
                }
                Some((_, "uses", it)) => it.starts_with("actions/") || it.starts_with("github/"),
                Some((_, key, value)) if value == "never" || value.contains("write") => {
                    (key, value) == ("security-events", "write")
                }
                Some((_, key, _)) => format!("{KEYS} {CODEQL_INPUTS}")
                    .split(' ')
                    .any(|known| known == key),
                None => false,
            };
            assert!(
                known,
                "{CODEQL}: `{name}` has a token that can change any alert. So it runs GitHub's own \
                 actions alone, and checks what another job left before it uploads that (ADR \
                 0211): `{line}`"
            );
        }
    }
    assert!(
        uploads > 0,
        "{CODEQL}: no job uploads the Rust scan's results."
    );
}

/// The scan of the Rust code runs what each crate brings, as other jobs do,
/// and that can save a cache under any key.
#[test]
fn no_job_that_uploads_for_codeql_restores_a_cache() {
    let Some(text) = workflows().remove(CODEQL) else {
        return;
    };
    let modes = text.lines().filter_map(entry);
    let modes: Vec<&str> = modes
        .filter(|(_, key, _)| *key == "cache-mode")
        .map(|(_, _, value)| value)
        .collect();
    assert!(
        text.lines().any(|line| line == "cache-mode: none") && modes == ["none"],
        "{CODEQL}: a job whose token can change any alert must restore no cache, which a crate's \
         code could have left (ADR 0211), not {modes:?}."
    );
}

/// What it says decides whether a pull request may merge.
#[test]
fn the_job_that_reports_runs_nothing_but_its_script() {
    let Some((_, reports)) = fork() else { return };
    let keys: Vec<&str> = reports.keys.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        ["if", "name", "needs", "runs-on", "steps", "strategy"]
    );
    let steps = reports.below("steps:");
    let started = steps.lines().filter(|line| indentation(line) == 0);
    assert_eq!(started.count(), 1, "one step");
    assert!(!steps.contains("uses:"), "{steps}");
}

/// Runs the script of the job that reports, for a job that ended as `result`.
fn report(reports: &Job, result: &str) -> Output {
    // The names of the two calls, below which their jobs show.
    const CALLS: &str = "${{ matrix.call == 'commit' && 'Commit checks' || 'Secret checks' }}";
    let env: BTreeMap<String, String> = reports
        .below("env:")
        .lines()
        .filter_map(entry)
        .map(|(_, name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let job = format!("{CALLS} / ${{{{ matrix.check }}}}");
    let expected = [
        ("CHECK", "${{ matrix.check }}"),
        ("JOB", job.as_str()),
        (
            "RESULT",
            "${{ fromJSON(needs[matrix.call].outputs.jobs || '{}')[matrix.job].result }}",
        ),
    ];
    assert!(
        env.iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .eq(expected),
        "{env:?}"
    );
    Command::new("bash")
        .args(["-e", "-c", &reports.below("run: |")])
        .env("CHECK", "Format and lint")
        .env("JOB", "Commit checks / Format and lint")
        .env("RESULT", result)
        .output()
        .expect("bash runs")
}

#[test]
fn a_job_that_passed_or_had_nothing_to_check_is_reported_as_passed() {
    let Some((_, reports)) = fork() else { return };
    for result in ["success", "skipped"] {
        let output = report(&reports, result);
        assert!(output.status.success(), "{result}: {output:?}");
        let says = String::from_utf8_lossy(&output.stdout);
        assert!(says.contains("Format and lint"), "{result}: {says}");
        assert!(!says.contains("::error::"), "{result}: {says}");
    }
}

/// One that gave no result never ran, or `fork.yml` knows it by another id.
#[test]
fn a_job_that_ended_otherwise_is_reported_as_failed() {
    let Some((_, reports)) = fork() else { return };
    for result in ["failure", "cancelled", "", "neutral"] {
        let output = report(&reports, result);
        assert!(!output.status.success(), "{result}: {output:?}");
        let says = String::from_utf8_lossy(&output.stdout);
        assert!(says.starts_with("::error::"), "{result}: {says}");
        assert!(
            says.contains("\"Commit checks / Format and lint\""),
            "{result}: it must say where the log is: {says}"
        );
        assert_eq!(says.contains("was stopped"), result == "cancelled");
    }
}
