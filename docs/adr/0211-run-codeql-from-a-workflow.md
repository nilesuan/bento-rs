# 0211. Run CodeQL from a workflow, so that a pull request from a fork is scanned too

- Status: accepted
- Date: 2026-12-29
- Amends [0064](0064-run-codeqls-extended-query-suite.md), [0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md) and [0210](0210-report-the-checks-of-a-push-on-a-forks-pull-request.md)
- Amended by [0212](0212-keep-the-dismissed-alerts-when-another-scan-takes-over.md): the move leaves what default setup uploaded, since the fifth step below also deletes dismissed alerts. Take the [guide's steps](../guides/new-project.md#move-codeql-from-default-setup), not these. For the same reason, the scans keep their names

## Context

The `main` ruleset holds a pull request until CodeQL's results for it are in, and while they hold a new alert of high or critical security severity, or of error severity ([RISK-09](../product/risks.md)). Code scanning's default setup ran CodeQL, with the extended query suite ([ADR 0064](0064-run-codeqls-extended-query-suite.md)), and it [scans no pull request from a fork](https://docs.github.com/en/code-security/concepts/code-scanning/setup-types). So since ADR 0210 such a pull request got every check of GitHub Actions, and still could not merge ([KI-85](../product/known-issues.md#known-issues)).

What GitHub does with a workflow that runs CodeQL instead:

- **It takes CodeQL's results from default setup or from a workflow, never from both.** While default setup is on, it [rejects](https://docs.github.com/en/code-security/reference/code-scanning/sarif-files/troubleshoot-sarif-uploads/default-setup-enabled) what a workflow uploads. Turning it on [disables](https://docs.github.com/en/code-security/reference/code-scanning/troubleshoot-analysis-errors/two-codeql-workflows) the workflow.
- **It takes the results of any run that a `pull_request` event started**, [whatever that run's token may do](https://docs.github.com/en/code-security/code-scanning/troubleshooting-code-scanning/resource-not-accessible). A fork's may only read. Another repository made this change, and [tried it first](https://github.com/aws/eks-hybrid-nodes-gateway/pull/54) with a pull request from a fork: it was scanned, and its check passed.
- **It compares a pull request with every configuration that has scanned `main`**: a workflow or default setup, each with its categories. While the pull request has no results of one, its check says "configuration not found", and the ruleset waits. One that no longer runs stays until its analyses are deleted, and [its alerts stay open](https://docs.github.com/en/code-security/reference/code-scanning/troubleshoot-analysis-errors/results-different-than-expected).

The alternatives were:

- **To take the rule out of the ruleset**, or let someone pass it for a fork's pull request. The first lets any pull request merge with such an alert. The second lets it pass every other check too, and since 2026-12-25 nobody can pass the ruleset.
- **To keep default setup, and scan forks from a workflow under another tool's name.** The rule holds for every pull request, so it could not ask for that tool on a fork's alone.
- **To go on pushing a fork's commits to a branch here**, whose pull request default setup scans. That runs the fork's workflows with this repository's secrets, which #408 is there to end.

## Decision

**[`codeql.yml`](../../.github/workflows/codeql.yml) runs CodeQL** on each push to `main` and on each pull request into it, from a fork or not. It scans what default setup scanned, the Rust code and the workflows, without a build and with the extended query suite. The ruleset stays as it is, since it knows CodeQL by its name, whichever of the two runs it. Default setup is off, and stays off.

**The scan of the Rust code does not upload its results.** To read Rust code, CodeQL [runs the build scripts](https://docs.github.com/en/code-security/reference/code-scanning/codeql/build-options-for-compiled-languages) of every crate and compiles their macros. Default setup did so beside a token that can change any alert, and so dismiss one that holds a merge. Now that scan's token can only read the code. Another job uploads what it found, and refuses results that name another tool, or a category of their own. The scan of the workflows runs nothing of the repository's, so it uploads its own. And no job here restores a cache (`cache-mode: none`), where what a crate runs, in any job, could leave files for one that uploads. The two jobs that upload run GitHub's own actions alone, as [ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md) has it for Scorecard. They leave Harden-Runner out, the fifteenth and sixteenth jobs that do ([ADR 0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md)), and the scan of the Rust code starts with it.

**The version of CodeQL is the one that the action's commit names** (`tools: linked`). Default setup took each new one as GitHub brought it out. Now a new one comes with Dependabot's pull request, whose merge scans `main` with its queries, so no scan runs on a schedule.

**The categories are the workflow's own**, `codeql/actions` and `codeql/rust`. GitHub deletes the analyses of a category from the newest back. Under default setup's, `/language:actions` and `/language:rust`, the workflow's would have had to go before those that default setup left. GitHub knows a scan by the workflow's file, the job that uploads it and its category, so whoever renames one of them goes through the last two steps below again.

**It runs in a public repository alone.** A private one has code scanning only with GitHub Code Security. One that has it takes the condition out, and gives each job `actions: read`.

**[`xtask/tests/forks.rs`](../../xtask/tests/forks.rs) holds the workflow to this**, in `cargo test`: which pushes and pull requests it scans, the languages, the queries and the categories, what each token may do beside which code, and that no job restores a cache.

## Moving from default setup

A repository that default setup has scanned, as this one, takes an admin and these steps, in this order. A new project whose organization turned default setup on has the workflow already, and starts at the fourth:

1. In its checkout, name it for the commands below, the last of which cannot be undone, and check that this prints its name, and not another repository's:

   ```sh
   export GH_REPO=$(gh repo view --json nameWithOwner --jq .nameWithOwner)
   echo "$GH_REPO"
   ```

2. See what default setup scans: `gh api "repos/$GH_REPO/code-scanning/default-setup" --jq '.languages, .query_suite'`. The workflow scans `actions` and `rust`, with the suite `extended`. Give it a job for each other language, such as one for a web app in TypeScript, or nothing scans that code any more.
3. Merge the workflow while default setup is still on, whose results its pull request merges on. The workflow's own are refused until the next step: there, both of its uploads fail, and CodeQL's check says "Error when processing the SARIF file". Neither holds the pull request.
4. Turn default setup off at once: `gh api -X PATCH "repos/$GH_REPO/code-scanning/default-setup" -f state=not-configured`. An upload of `main`'s first scan that came before this has failed, so run that job again. The workflow is on if `gh api "repos/$GH_REPO/actions/workflows/codeql.yml" --jq .state` prints `active`. Where default setup had disabled it, `gh workflow enable codeql.yml` turns it on, since GitHub does not, and its first scan of `main` comes with the next push.
5. When the results of each of the workflow's scans of `main` are in, delete the analyses that default setup left of it, from the newest back:

   ```sh
   analyses="repos/$GH_REPO/code-scanning/analyses"
   for id in $(gh api --paginate "$analyses?tool_name=CodeQL&ref=refs/heads/main&per_page=100" \
     --jq '.[] | select(.analysis_key | startswith("dynamic/github-code-scanning/")) | .id'); do
     gh api -X DELETE "$analyses/$id?confirm_delete=true" >/dev/null || break
   done
   ```

6. Push to each open pull request once more. Until then, it lacks the workflow's results.

When you are done, run `unset GH_REPO`, unless you came from the [guide](../guides/new-project.md#7-protect-the-repository), which still needs it.

## Consequences

- **A pull request from a fork can merge once its checks have passed**, as one from a branch here can.
- **A pull request brings its own scan.** GitHub runs the pull request's copy of `codeql.yml`, so one that changes it can leave a query out, or report what it likes, as [ADR 0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md#consequences) says of the other workflows. Default setup was out of its reach. A crate that it brings can do the same to what CodeQL finds in the Rust code, as it could before, since its build script runs where those results are made. The scan of `main` after the merge undoes neither: it runs the same file, and the same crates. What stops them is the [review](../../CONTRIBUTING.md#reviewing-a-pull-request), which reads first what a pull request changes under `.github/`, and what it has CI run as it builds.
- **A pull request is scanned as its merge into `main`**, where default setup scanned its last commit as it was.
- **The rule of the ruleset holds Dependabot's pull requests too.** [Its exception](https://docs.github.com/en/code-security/concepts/code-scanning/merge-protection#exceptions-and-limitations) is for those that default setup scans.
- **A scan that failed can be run again**, and so can the upload of the Rust code's alone, for a day. GitHub refused to run default setup's again, so only another push brought a new one.
- **What CodeQL found in the Rust code is an artifact of the run for a day**, which anyone who is signed in to GitHub can download. That of `main` holds what code scanning shows only to whoever may write. Whoever has the code, which is public, can scan it for the same.
- **A scan whose token can only read warns** that it may not ask GitHub for features to try, and that it takes the version that the action names. Both are meant.
- **A project made from Bento has CodeQL from its first push**, with nothing to set, unless its organization turns default setup on for new repositories. But default setup [takes up a language](https://docs.github.com/en/code-security/concepts/code-scanning/setup-types) once a repository has code in it, and the workflow does not: whoever adds one adds a job for it.
- **It has not run on a real pull request from a fork**, which takes another account. On this decision's own ([#499](https://github.com/nilesuan/bento-rs/pull/499)), [its first scan](https://github.com/nilesuan/bento-rs/actions/runs/52513959191) ran the same 24 queries over the workflows, and 40 over the 506 Rust files, as [default setup's](https://github.com/nilesuan/bento-rs/actions/runs/52513954274). GitHub refused its results for one reason: default setup was on. What is left to see on a real one is that GitHub takes them from a token that can only read.
