# 0059. Check the workflows' security with zizmor, and keep no token on disk

- Status: accepted
- Date: 2026-12-13
- Amended by [0073](0073-pin-dtolnay-rust-toolchain-by-commit-in-every-job.md): `.github/zizmor.yml` holds every action to a full commit, `dtolnay/rust-toolchain` included
- Amended by [0075](0075-check-that-workflows-pin-what-they-run.md): `cargo test` refuses a `docker://` image named by a version tag without its digest, which this job passes, so that no longer rests on review
- Amended by [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md): the checkout of `claude.yml` keeps no token on disk either
- Amended by [0210](0210-report-the-checks-of-a-push-on-a-forks-pull-request.md): the two calls of `fork.yml` ignore `self-repository` too, for the reason that those of `ci.yml` do

## Context

A workflow runs with its job's token, and a release's job may push packages and sign the image ([ADR 0057](0057-keep-the-signing-key-to-version-tags.md)). What a change to a workflow can do wrong is mostly not a syntax error: an action named by a tag that its owner can move, as trivy-action's were in March 2026 ([ADR 0030](0030-pin-scan-and-sign-the-image.md)); an event's text in a script; a trigger that runs with secrets for anyone; a token left on disk while dependencies' build scripts run; permissions broader than a job uses.

What checked the workflows:

- **actionlint** (Workflow lint) checks their syntax and expressions, and shellcheck their scripts. It does not check how an action is pinned, or what a step may leak.
- **CodeQL's default setup** analyzes them with its default suite, of high precision only; its query for actions named by tag has medium precision, so it does not run (#145).
- **CodeRabbit's reviews** run zizmor, but as comments on the files a pull request changes. They hold nothing, and the allowed `dtolnay/rust-toolchain@stable` lines showed among them as errors (#145).
- **Review**, and `.github/AGENTS.md`, which asks a job that builds what ships to check out with `persist-credentials: false`. The others kept the token on disk while they compiled dependencies, whose build scripts can read it: `actions/checkout` v6 and later keep it in a file under `$RUNNER_TEMP` rather than in `.git/config`, which keeps it out of an artifact of the workspace, but not from a build script.

zizmor 1.33.1, run over the repository on 2026-12-13, reported 23 findings of low severity or more: the 8 `@stable` lines, 11 checkouts that keep the token, the `issue_comment` trigger of `claude.yml`, Dependabot's 3-day cooldown for base images, and 2 suggestions to write `$/` for this repository's reusable workflows. Its online audits found no commit that is not its action's, no version comment that names another commit, and no advisory against a version in use.

The alternatives were:

- **zizmor-action**, which runs the zizmor version its input names, `latest` by default, and by default uploads its findings to code scanning, which needs `security-events: write`;
- **poutine** 1.1.6, whose 13 rules check none of tag pins and tokens left on disk;
- **an xtask check of pins alone**, which #145 proposes. It can hold `dtolnay/rust-toolchain` to `@stable` in read-only jobs, which zizmor cannot, and checks nothing else.

## Decision

- **A new job of [`commit.yml`](../../.github/workflows/commit.yml), Workflow security, runs zizmor 1.33.1 from its image, pinned by digest**, as Workflow lint runs actionlint. It reads every workflow and [`.github/dependabot.yml`](../../.github/dependabot.yml), on every push, and fails on a finding of low severity or more, so on any but an informational one. Low, not medium: with a token, zizmor sees that a checkout is `actions/checkout` v6 or later, and rates one that keeps the token low, since an artifact of the workspace no longer carries it. With the job's token, which can only read, its online audits ask GitHub whether each pinned commit belongs to its action, whether its version comment names it, and whether an advisory names that version.
- **[`.github/zizmor.yml`](../../.github/zizmor.yml) holds its settings**: every action by a full commit, except `dtolnay/rust-toolchain`, which may go by branch. That policy covers actions alone. zizmor 1.33.1 fails a `docker://` image with no tag, but reports one named by a version tag without its digest only in its pedantic persona, which CI does not use.
- **A finding is fixed, or ignored where it is found**, with a `# zizmor: ignore[<audit>]` comment and its reason beside it, and the maintainer's agreement. The five ignored on 2026-12-13: the Claude workflow's `issue_comment` trigger, since claude-code-action refuses an actor without write access; its checkout, which the maintainer's setup keeps as it is, with a token that can only read; the base images' 3-day cooldown, chosen in ADR 0030; and the two calls of [`ci.yml`](../../.github/workflows/ci.yml) to the other workflows, for which zizmor asks for `$/`, GitHub's self-repository syntax since July 2026, which actionlint 1.7.12, its newest release, rejects.
- **Every job of CI checks out with `persist-credentials: false`**, not only those that build what ships. No job of CI uses git over the network after its checkout. The Claude workflow's checkout, ignored above, is the one exception.
- **The job is a required check of the `main` ruleset**, as each job of `commit.yml` is, once it has passed on `main`.
- **A release needs every check that the `main` ruleset requires.** [`release.yml`](../../.github/workflows/release.yml) published only a commit whose push run of `ci.yml` passed. It now also reads the checks that the ruleset requires when the release runs, and refuses a commit whose run did not pass each one. A commit from before Workflow security was required has no result for it, and its release would publish workflows that the check never read. GitHub gives a private repository on GitHub Free no rulesets, and answers the request there with a 403 that says to upgrade: that answer alone counts as no ruleset, and any other failure stops the release. The run's jobs are GitHub Actions' checks, so a check that the ruleset binds to another app stops the release too, until the step reads it. The image job publishes only once both checks, of the commit and of where the key is kept, ran in its own attempt: a re-run of the failed jobs alone would keep their results from before, though the ruleset may have changed since.

## Consequences

- A change that names an action by a tag or a branch, puts an event's text in a script, adds a dangerous trigger, or keeps the token on disk fails before it merges, in this repository and in each project made from the template.
- The token is no longer on disk while CI compiles dependencies.
- An image of a `docker://` step named by a version tag, without its digest, passes the job. The root's AGENTS.md still asks for the digest, and review holds that.
- The job checks the workflows, its settings and the ignores as the branch writes them, so a pull request can weaken the check in the change that it checks. A required check bound to GitHub Actions says which app reported it, not which policy it ran. Like every check of CI, it holds as far as the review of that diff does.
- A commit of `main` whose run lacks a check that the ruleset requires, such as one from before Workflow security was required, is refused: release a later commit. That holds only for a commit that has this step. A tag runs the `release.yml` of the commit it names, so a commit from before this decision is held to its run's result alone, and no later workflow can change that: only an admin can push a `v*` tag, and tags none of those. A repository whose `main` has no ruleset that requires checks, such as one on classic branch protection, or a private one on GitHub Free, keeps only the check of the run's result.
- `dtolnay/rust-toolchain` may go by any branch, in any job, as far as zizmor knows. #145 stays open for a check that holds it to `@stable` in read-only jobs.
- zizmor's image is updated by hand, as actionlint's is, in `commit.yml` and in the command of [`.github/AGENTS.md`](../../.github/AGENTS.md#commands), which runs offline, without the online audits: a token handed to it could reach more than this repository. A new release may add audits, and so new findings: fix them, or ignore them as above, in the pull request that updates it.
- Only informational findings do not fail, so a new release of zizmor may bring low ones to fix. The `$/` ignores end once actionlint accepts `$/`.
