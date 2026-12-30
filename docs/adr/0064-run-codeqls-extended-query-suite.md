# 0064. Run CodeQL's extended query suite

- Status: accepted
- Date: 2026-12-13
- Amended by [0073](0073-pin-dtolnay-rust-toolchain-by-commit-in-every-job.md): `dtolnay/rust-toolchain` is named by a commit in every job, which replaces this record's notes on its `@stable` lines
- Amended by [0211](0211-run-codeql-from-a-workflow.md): a workflow runs CodeQL, with the same suite, and default setup is off. So the suite is in the repository, and a project takes it along

## Context

Code scanning's default setup runs CodeQL on each push to `main` and each pull request, over the Rust code and the GitHub Actions workflows. Since 2026-12-09, the `main` ruleset holds a pull request while CodeQL reports on it an alert of high or critical security severity, or one of error severity ([risks](../product/risks.md), RISK-09).

Until 2026-12-13, the setup ran CodeQL's default query suite. That suite holds only queries of high precision. The extended suite adds queries of lower precision, or of lower severity, which find more and are wrong more often. It is a setting, with no workflow to change and nothing more to pay for on a public repository.

## Decision

- **The default setup runs the extended query suite**, since 2026-12-13 at 09:19:54Z: `gh api -X PATCH repos/{owner}/{repo}/code-scanning/default-setup -f query_suite=extended`, or Settings, then Code security, then CodeQL analysis.
- **The ruleset's thresholds stay as they are.** An alert of high or critical security severity, or of error severity, holds a pull request, whichever suite raised it.
- **Each new alert is fixed, or dismissed as [`.github/AGENTS.md`](../../.github/AGENTS.md) says.** An agent may dismiss an alert in code compiled only for tests; any other dismissal needs the maintainer's agreement.

## Consequences

- The first run with it, [49092012953](https://github.com/nilesuan/bento-rs/actions/runs/49092012953) on `bd80914`, passed in 7 minutes, as the runs before it did.
- It raised 8 alerts, all `actions/unpinned-tag`: the 8 `dtolnay/rust-toolchain@stable` lines of `commit.yml` and `pull-request.yml`. Each is of warning severity and medium security severity, so none holds a pull request.
  - They are the exception that [ADR 0030](0030-pin-scan-and-sign-the-image.md) makes, and that zizmor allows ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)): the action has branches, not versions.
  - On 2026-12-13, with the maintainer's agreement, they were dismissed as `won't fix`, with that reason, as are the two that #163 and #164 add once they merge. #145 tracks a check that holds the action to `@stable` in read-only jobs.
- Queries of lower precision will flag some code that is not a flaw. Each such alert costs a review, and a dismissal with its reason.
- A project made from the template chooses the suite in its own settings. Nothing in the repository carries it.
