# 0069. Report the mutants that no test catches, on each pull request

- Status: accepted
- Date: 2026-12-13

## Context

The tests pass when the code does what they check. They do not say what they leave unchecked: a line that every test runs, but whose effect no test asserts, passes as well as one that a test pins down, and coverage counts both as covered.

Mutation testing measures what the tests check. It makes mutants of the code, each with one small edit, such as `>` made `>=`, a condition made `true`, or a function's body replaced by a default value, and runs the tests on each. A test should fail on every mutant. A mutant on which they all pass is missed: the line it changed is not checked as closely as it could be, or the edit changes nothing that matters.

cargo-mutants does this for Rust, under the MIT licence; 27.1.0, of 2026-06-02, is its latest release. It never mutates a test, and `--in-diff` limits it to the lines that a diff adds or alters. Each mutant costs a build and a test run, so the whole workspace would take hours, where a change's mutants take minutes.

On 2026-12-13, on a developer machine, with 3 build jobs beside other builds, it tested the change of 366f703 (#108, which cancels only an order that is still placed) with the tests that need no service of the six packages that `cargo xtask affected` selects for it. Those tests took 350 seconds without a mutant, then the 14 mutants 349 seconds: 5 were caught, 3 did not build, and 6 were missed.

- 4 are in the Postgres adapter, whose only tests are the contract tests that need Postgres. Run with them, against a Postgres container, they caught all 4.
- 2 make `OrderError::is_changed_concurrently` `true`, in the function and in the guard that calls it, so that every cancel that fails is tried once more. The answer is the same, and no test checks that a cancel that fails for another reason, such as `orders.already_cancelled`, is not tried again.

## Decision

- **A workflow of its own, [`mutants.yml`](../../.github/workflows/mutants.yml), runs cargo-mutants 27.1.0 on each pull request whose change holds Rust code, or changes the workflow.** It reports and never gates, so it is no job of `pull-request.yml`:
  - [`.github/AGENTS.md`](../../.github/AGENTS.md) makes each new job of `commit.yml` and `pull-request.yml` a required check of the `main` ruleset;
  - `ci.yml` calls both on each push to `main`, and a release needs every required check of that run ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)).

  A workflow of its own stays out of all three: no ruleset requires it, `ci.yml` does not call it, and no release waits for it. `.github/AGENTS.md` says so, beside its rule on required checks.
- **It mutates only the lines that the change adds or alters**: `--in-diff`, with the diff between the pull request's merge commit and its first parent, the base, as the integration tests choose theirs.
- **Each mutant runs the tests that need no service of the packages that `cargo xtask affected` selects**, as Tests without services runs them ([ADR 0022](0022-check-what-a-change-affects.md)): `--test-package` for each, or `--test-workspace=true` when every package is. A test that needs a service is not run: the job starts no service, and each such test would run once for each mutant.
- **It runs those tests once without a mutant first, and skips cargo-mutants' own baseline**, which runs only the tests of the packages that it mutates: if a test of another package failed without a mutant, every mutant would count as caught. When they fail, the job tests no mutant and says why, and Tests without services fails.
- **Its time is bounded.** A mutant's build stops at 10 minutes, and its tests at 5, after which it counts as timed out. cargo-mutants stops at 45 minutes, and the job at 70. It is not sharded: a change with more mutants than fit is reported in part, with how many were tested.
- **It passes whatever it finds**: missed mutants, timeouts, the 45 minutes, and tests that fail without a mutant. It fails only on its own error, such as a diff that does not match the tree. The job's summary holds the counts and each missed mutant, cargo-mutants annotates each missed mutant on the change, and `mutants.out`, with each mutant's diff and log, is kept as an artifact for 7 days.
- **It installs cargo-mutants with `taiki-e/install-action`, which checks the release binary against the hash that its manifest holds**, and falls back to nothing, as the Dependencies job installs cargo-deny ([ADR 0056](0056-check-every-crates-advisories-and-licences.md)). It restores the dependencies that Tests without services saves on `main` (`shared-key: test`), and saves none.
- **Each mutant is built in the checkout (`--in-place`)**, which the runner then discards. Run locally, as [testing](../testing.md#commands) shows, cargo-mutants mutates a copy of the tree instead, without what git ignores (`--gitignore=true`): by default it copies everything but the top `target/`, `.env` and any worktree kept inside the clone included.

## Consequences

- **A missed mutant is a question for the review, not a verdict.** A test that needs a service may check its line, as the contract tests check the adapters' SQL; the edit may change nothing that matters; or a test may be worth writing. As the job holds nothing, nothing is skipped or allowed: no `#[mutants::skip]`, and no `.cargo/mutants.toml`.
- **A change to tests alone has no mutant**, and the job says so. A pull request that changes no Rust file, nor the workflow, starts no run.
- **GitHub shows at most 10 warning annotations of a step** ([check runs](https://docs.github.com/en/rest/checks/runs)), so a change with more missed mutants shows only the first 10 on its lines. The summary lists them all.
- **Each pull request whose change holds Rust code spends runner time**: its tests once, then a build and a test run for each mutant. GitHub's runners are free for a public repository. A project whose repository is private pays for the minutes, up to 70 a run, and may leave the workflow out.
- **It runs the pull request's code with a token that can only read**, from `pull_request`, as `pull-request.yml` does, so a pull request from a fork gets it too, with no secret.
- **It finds the cache by the job id of Tests without services, the toolchain, and the build's environment variables, such as those whose names start with `CARGO` or `RUST`.** Renaming that job, or setting such a variable in one workflow and not the other, leaves this job building every dependency.
- **cargo-mutants' version is written in `mutants.yml`, and in the commands of `.github/AGENTS.md` and [testing](../testing.md#commands), and updated by hand**, to one that the pinned `install-action`'s manifest holds a hash for. Dependabot updates the actions, not the tool. A new version may add kinds of mutants, and so new missed ones, which hold nothing.
- **A project made from the template gets the workflow**, and needs no ruleset change and no secret for it.
