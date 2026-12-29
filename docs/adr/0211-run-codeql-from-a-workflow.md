# 0211. Run CodeQL from a workflow, so that a pull request from a fork is scanned too

- Status: accepted
- Date: 2026-12-29
- Amends [0064](0064-run-codeqls-extended-query-suite.md), [0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md) and [0210](0210-report-the-checks-of-a-push-on-a-forks-pull-request.md)

## Context

The `main` ruleset holds a pull request until CodeQL's results for it are in, and while they hold a new alert of high or critical security severity, or of error severity ([RISK-09](../product/risks.md)). Code scanning's default setup ran CodeQL, with the extended query suite ([ADR 0064](0064-run-codeqls-extended-query-suite.md)), and it [scans no pull request from a fork](https://docs.github.com/en/code-security/concepts/code-scanning/setup-types). So since #408 such a pull request got every check of GitHub Actions, and still could not merge (KI-85).

What GitHub does with a workflow that runs CodeQL instead:

- **It takes CodeQL's results from default setup or from a workflow, never from both.** While default setup is on, it [rejects](https://docs.github.com/en/enterprise-server@3.17/code-security/how-tos/scan-code-for-vulnerabilities/troubleshooting/troubleshooting-sarif-uploads/default-setup-enabled) what a workflow uploads.
- **It takes the results of any run that a `pull_request` event started**, [whatever that run's token may do](https://docs.github.com/en/code-security/code-scanning/troubleshooting-code-scanning/resource-not-accessible). A fork's may only read. Another repository made this change, and [tried it first](https://github.com/aws/eks-hybrid-nodes-gateway/pull/54) with a pull request from a fork: it was scanned, and its check passed.
- **It compares a pull request with every configuration that has scanned `main`**, and says "configuration not found" while the pull request has no results of one. The ruleset then waits for them. A configuration that no longer runs stays there until it is deleted.

The alternatives were:

- **To take the rule out of the ruleset**, or let someone pass it for a fork's pull request. The first lets any pull request merge with such an alert. The second lets it pass every other check too, and since 2026-12-25 nobody can pass the ruleset.
- **To keep default setup, and scan forks from a workflow under another tool's name.** The rule holds for every pull request, so it could not ask for that tool on a fork's alone.
- **To go on pushing a fork's commits to a branch here**, whose pull request default setup scans. That runs the fork's workflows with this repository's secrets, which #408 is there to end.

## Decision

**[`codeql.yml`](../../.github/workflows/codeql.yml) runs CodeQL** on each push to `main`, on each pull request into `main`, and each Monday, for the queries that came since the last push. It scans what default setup scanned, the Rust code and the workflows, without a build and with the extended query suite. The ruleset stays as it is, since it knows CodeQL by its name, whichever of the two runs it.

**Default setup is off, and stays off.** Turning it on disables the workflow.

**One job scans, and another uploads.** To read Rust code, CodeQL [runs the build scripts](https://docs.github.com/en/code-security/reference/code-scanning/codeql/build-options-for-compiled-languages) of every crate and compiles their macros. Default setup did so beside a token that can change any alert, and so dismiss one that holds a merge. Now the scan's token can only read, and the job that may write to code scanning runs GitHub's own actions alone, as [ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md) has it for Scorecard. So it leaves Harden-Runner out, the fifteenth job that does ([ADR 0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md)), and the scan starts with it.

**It runs in a public repository alone.** A private one has code scanning only with GitHub Code Security. One that has it takes the condition out.
