# 0210. Run the checks of a push on a pull request from a fork, and report them under their names

- Status: accepted
- Date: 2026-12-29
- Amended by [0211](0211-run-codeql-from-a-workflow.md): CodeQL scans a pull request from a fork too, so it can merge
- Amends [0045](0045-test-in-tiers.md), [0059](0059-check-the-workflows-security-with-zizmor.md), [0061](0061-scan-every-commit-for-secrets-with-betterleaks.md) and [0068](0068-record-what-each-ci-job-connects-to-with-harden-runner.md)

## Context

The `main` ruleset requires eighteen checks of GitHub Actions, by name. Six are jobs of `pull-request.yml`, which every pull request into `main` starts. The other twelve, `commit.yml`'s eleven and Secrets, start on a push, and a push to a fork starts nothing here. So a pull request from a fork waited for them until the maintainer had read it and pushed its commits to a branch of this repository ([ADR 0045](0045-test-in-tiers.md#consequences)). There they ran as those commits define them, with this repository's secrets, which the [threat model](../product/threat-model.md) accepted as S-4, since nothing better was there (#408). Four issues are kept for newcomers, whose first pull request would have met this.

A pull request from a branch of this repository must stay as it is: each required check runs once, on its push. And no skipped job may have the name of a required check, since the ruleset takes a skipped check for one that passed, so it could stand in for one that failed.

What GitHub does was tried here, on 2026-12-29, on a branch and on this decision's own pull request ([#496](https://github.com/nilesuan/bento-rs/pull/496)):

- A job of a called workflow is reported as `<call> / <job>`, so never under the name that the ruleset requires.
- A job that its `if:` skips is reported under its `name:` with any expression in it unread. So a matrix that is skipped is reported once, as `matrix.check` where that is its name's expression. A call that is skipped is reported once too, under its own name.
- A called workflow can give `toJSON(jobs)` as an output, the result of each of its jobs by its id, whatever they are. The caller gets it when a job failed, ran out of time or was stopped too. A job that ran out of time ends as `cancelled`, and so does its call.
- "Re-run failed jobs" runs again the jobs that wait for one that is run again, with its new result.

The alternatives were:

- **To start `commit.yml` and `secrets.yml` on pull requests too, and skip their jobs for a branch of this repository.** The skipped ones would have the names that the ruleset requires. With an expression in each name, they would not. But a push skips jobs too, where they have nothing to check, and those would then never report the name that the ruleset waits for.
- **To require the names that a call gives**, `Commit checks / Format and lint` and so on, or one check that stands for a whole tier. A push has to report the same names, so the ruleset, which only the maintainer changes, and the workflows would change at the same moment, every open pull request would wait for its next push, and `release.yml` compares the names that the ruleset requires with the jobs of `ci.yml`.
- **`workflow_run` or `pull_request_target`**, which run as `main` has them, with a token that may write checks, and with the repository's secrets, on an event that anyone can cause. [`.github/AGENTS.md`](../../.github/AGENTS.md) forbids the second for a pull request's code.
- **To copy the twelve jobs into a workflow for forks.** Two copies of 600 lines would drift apart.

## Decision

**A new workflow, [`fork.yml`](../../.github/workflows/fork.yml), runs the checks of a push on a pull request from a fork.** It starts on each pull request into `main`, and on no other, for the reason of [ADR 0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md):

- **It calls `commit.yml` and `secrets.yml`**, which run on what the pull request would make of `main`, as `pull-request.yml` does. Its token can only read the code, and GitHub gives a fork's pull request no secret. A push to the pull request stops the commit checks of the one before it, and never a scan for secrets ([ADR 0061](0061-scan-every-commit-for-secrets-with-betterleaks.md)).
- **A job for each of their twelve jobs then reports how that one ended, under its name**, the one that the ruleset requires. It passes where the job passed, or was skipped with nothing to check, as the ruleset takes a push's. For any other end, and for none, it fails, and names the job whose log says why.
- **For a pull request from a branch of this repository, all of it is skipped**, and shows as three skipped checks, `Commit checks`, `Secret checks` and `matrix.check`, whose names no ruleset requires. A pull request is a fork's when the repository of its head has another name than this one, or none, once the fork is deleted.

**The jobs that report leave Harden-Runner out**, a kind that ADR 0068 did not name: what they say decides whether a pull request may merge, and they run nothing but a script of a few lines, which connects to nothing. Fourteen jobs now leave it out, counting these as one.

**The two calls carry the comment `# zizmor: ignore[self-repository]`**, as `ci.yml`'s three do, and for the reason that [ADR 0059](0059-check-the-workflows-security-with-zizmor.md) gives: actionlint 1.7.12 rejects the `$/` that zizmor asks for.

**[`xtask/tests/forks.rs`](../../xtask/tests/forks.rs) holds the workflow to this**, in `cargo test`: it lists each job of the two workflows, by its id and name; each of those jobs is skipped for one reason alone, that there is nothing to check, and has no key that would make its result say something else than its check, such as `continue-on-error`; nothing in it has the name of a required check while it is skipped, and nor has a job of any other workflow; and its script passes and fails as above. `xtask/tests/selector.rs` runs the script by which What changed chooses the checks on the merge of a pull request too.

## Consequences

- **Nobody needs to push a fork's commits to a branch here any more.** S-4 ends for whoever does not: such a push still runs the workflows as those commits define them, with this repository's secrets.
- **A pull request from a fork shows each of the twelve twice**: as `Commit checks / Format and lint`, where its log is, and as `Format and lint`, which the ruleset reads. The second comes once all of the first have ended.
- **GitHub may ask the maintainer to approve the run** of someone who is new, or of anyone from outside, as the repository's setting says. That stays the maintainer's.
- **What still rests on review is the workflows themselves**, as ADR 0141 says of every pull request. GitHub runs a pull request's own workflow files, so one that changes `fork.yml` can report what it likes. The maintainer reads a change to `.github/` before merging it. What such a change can take is the token that reads a public repository.
- **The checks run on the merge**, where a push's run on its branch. So GitHub starts none while the pull request conflicts with `main`, and a clash with what `main` had gained by then fails before the merge rather than after it.
- **A commit of a fork can still go unscanned for secrets**, if another replaces it while GitHub starts no run: during such a conflict, or while a run waits for the maintainer's approval. Until now, none was scanned before the maintainer pushed it here.
- **Two pull requests with the same last commit share its checks**, since GitHub keeps a check with its commit. So one from a fork whose last commit is also that of a branch here reports on it too, under the same names.
  - What passes there has passed on the same code, merged into `main`.
  - Whoever has the fork can push to it while its run goes on. That stops the run, and its checks then show as failed on the commit that the branch still has, where they can hold up its pull request. `pull-request.yml` has been open to this all along, with its six. It is accepted: if a push stopped nothing, one pull request could fill every runner. The next push to the branch has checks of its own, and the maintainer can close the other pull request.
  - Which of two results the ruleset takes was not tried.
- **A new job of `commit.yml` or `secrets.yml` goes in the list of `fork.yml` too**, with its name; so does a new name. `cargo test` fails until it does.
- **A pull request from a fork still cannot merge**: the ruleset also requires CodeQL's result, and code scanning's default setup scans no pull request from a fork ([KI-85](../product/known-issues.md)). That is the next step of #408.
- **It has not run on a real pull request from a fork**, which takes another account. For three commits of #496, the condition was turned round, so that the pull request counted as a fork's:
  - In [one run](https://github.com/nilesuan/bento-rs/actions/runs/52505742034), the twelve checks ran on its merge into `main`, and each was reported under its name. Eleven passed. Tests without services failed, as it had to, since `forks.rs` refuses the turned condition, and its report named the job with the log.
  - A newer push stopped the commit checks of [the next](https://github.com/nilesuan/bento-rs/actions/runs/52506584614), whose reports said so, and left its scan for secrets alone.
  - [The last](https://github.com/nilesuan/bento-rs/actions/runs/52506746234) was stopped by hand, and reported nothing under a name that the ruleset requires.

  What is left to see on a real one is GitHub's own part: the approval, the token that can only read, and that the ruleset takes the reports.
- **Claude's review does not run on it**: its job needs a secret.
- **A project made from Bento** takes `fork.yml`, the output `jobs` of the two workflows, and the test, and needs no change to its ruleset. One that takes no pull request from a fork can delete `fork.yml`: the test then has nothing to hold.
