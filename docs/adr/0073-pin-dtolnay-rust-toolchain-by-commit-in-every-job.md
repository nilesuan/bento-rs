# 0073. Pin `dtolnay/rust-toolchain` by a commit of its master branch, in every job

- Status: accepted
- Date: 2026-12-16
- Amends [0030](0030-pin-scan-and-sign-the-image.md) and [0059](0059-check-the-workflows-security-with-zizmor.md)

## Context

[ADR 0030](0030-pin-scan-and-sign-the-image.md) names every action by commit, but one: `dtolnay/rust-toolchain` publishes branches, not versions, so the jobs that build nothing that ships named it by branch, `@stable`. [ADR 0059](0059-check-the-workflows-security-with-zizmor.md) gave it a `ref-pin` policy in [`.github/zizmor.yml`](../../.github/zizmor.yml), which let it go by any branch or tag, in any job, while `"*": hash-pin` held every other action to a full commit. On `main`, at `a8e2733`, 12 lines named it `@stable`: `commit.yml` L63, L93, L127, L164, L244 and L357, `dast.yml` L61 and L115, `mutants.yml` L50, `pull-request.yml` L64 and L102, and `rescan.yml` L131.

The exception cost each pull request that added such a line, as #177 found at `51b29ec`:

- CodeQL's extended suite ([ADR 0064](0064-run-codeqls-extended-query-suite.md)) reports each `@stable` line as an `actions/unpinned-tag` alert, of medium security severity. That holds no merge, since the `main` ruleset holds a pull request only on an alert of high or critical security severity, or of error severity, but a new alert fails CodeQL's check on the pull request that adds it. #163, #164 and #165 each added such lines, and their checks concluded `failure`. Each of the 12 alerts was dismissed as `won't fix`.
- OpenSSF Scorecard ([ADR 0060](0060-score-the-supply-chain-with-openssf-scorecard.md)) counts a commit of `main` as checked by a SAST tool only if such a check on its pull request's head commit concluded `success` or `neutral` (`checks/raw/sast.go`, in Scorecard v5.7.0). Those three commits were not, so it scored SAST 9 of 10: "27 commits out of 30 are checked with a SAST tool" (code scanning alert 49).

One job named the action by commit already. The minimum-version job of `pull-request.yml` names `d915a31d3cb64096b97269d1c7dd6373c82e7d31`, a commit of the action's master branch, with `# master` beside it, and passes the toolchain, the `rust-version` of `Cargo.toml`, as its `toolchain` input. Dependabot moves that pin: #167 moved it from `df2a88e`. The action's README asks for this form: a `toolchain` input goes with a master revision, and a full-length commit must be in master's history, since any other, such as the head of the `stable` branch, `e3de266`, will eventually be garbage-collected. That head's parent is master's head, and the two differ only in `action.yml`'s `toolchain` input, which master requires, and which `stable` sets to `stable` by default. So a commit of master given `toolchain: stable` installs what `@stable` installs: the newest stable release, whatever the commit, since the action passes `stable` to `rustup toolchain install` as it is.

The options were:

1. keep the exception, and dismiss each new line's alert: SAST's score recovers once the three commits leave Scorecard's window of 30, and falls again at the next pull request that adds a Rust job;
2. name the action by a commit of master in every job, with `toolchain: stable`.

The second was taken, as #177 proposed, since the maintainer had asked for each such choice to take the proposed option.

## Decision

- **Every job names `dtolnay/rust-toolchain` by the same commit of its master branch**, the one that the minimum-version job names: `d915a31d3cb64096b97269d1c7dd6373c82e7d31`, "Add 1.100.1 patch release", made on 2026-12-10, and master's head on 2026-12-16. `# master` stands where a version would, since the action has none.
- **Each step passes its toolchain as the `toolchain` input**: `stable`, but in the minimum-version job, which passes `Cargo.toml`'s `rust-version`. Format and lint still passes its `components`. Master's `action.yml` fails a step that passes no toolchain.
- **zizmor holds it to a full commit, as every other action.** [`.github/zizmor.yml`](../../.github/zizmor.yml) loses its `ref-pin` policy, and `"*": hash-pin` covers every action and reusable workflow.
- **Dependabot moves the 13 pins together**, in its weekly group of actions, to master's newest commit, and leaves each `# master` as it is.

## Consequences

- A pull request that adds a Rust job names the action by commit, as the other jobs do, so CodeQL raises no `actions/unpinned-tag` alert on it, its check can pass, and Scorecard counts its commit. The three commits whose check failed, the 16th to 18th of `main` at `a8e2733`, stay in Scorecard's window until 15 more commits land.
- The jobs run the installer that a review last let in, not whatever the branch holds when they start. The compiler still floats: `stable` is the newest stable release on the day a job runs, as [ADR 0030](0030-pin-scan-and-sign-the-image.md) accepts of CI's toolchain.
- zizmor no longer lets the action go by any branch, in any job ([ADR 0059](0059-check-the-workflows-security-with-zizmor.md)). Of what #145 asks for, the check that refuses a `docker://` image named by a version tag without its digest is left. With these settings, zizmor 1.33.1, run offline on 2026-12-16, passed the workflows, and failed a step that named the action `@stable` or `@master`, or `actions/checkout` by a tag.
- Dependabot's cooldown of 7 days did not hold back master's newest commit: #167 proposed it three days after it was made. So its group may move the 13 pins to a commit only days old, which the review of its pull request then reads.
- This record replaces the notes of [ADR 0064](0064-run-codeqls-extended-query-suite.md) and [ADR 0066](0066-rescan-the-released-image-and-mains-crates-every-week.md) on the `@stable` lines, which stay as written.
- A project made from an earlier commit names the action so in its own workflows, and drops the policy from its `.github/zizmor.yml`, or keeps the exception, with its alerts.
