# GitHub

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too.

| File | When it runs | What it does |
| --- | --- | --- |
| `workflows/commit.yml` | On each push to a branch other than `main`, and from `ci.yml` | Asks `cargo xtask affected` what the branch can affect since it left `main`. Then it checks that without services: format, lint, the tests that need no service, the migrations, unused dependencies (cargo-machete), the dependencies' advisories, licences and sources (cargo-deny, with the root's `deny.toml`), the workflows (actionlint and shellcheck), their security (zizmor, with `zizmor.yml`), every commit of the history for secrets (Betterleaks, with `betterleaks.toml`) and the docs ([what CI runs](../docs/testing.md#what-ci-runs)) |
| `workflows/pull-request.yml` | On each pull request, and from `ci.yml` | Runs the integration tests the change calls for, with only their services, started from `docker-compose.yml`. When the dependencies or the toolchain change, it also checks the minimum Rust version. When those or the image's recipe change, it builds the image, starts its binary and scans it |
| `workflows/ci.yml` | On each push to `main`, and from Run workflow | Calls both of the others, on everything ([ADR 0045](../docs/adr/0045-test-in-tiers.md)) |
| `actionlint.yaml` | With the Workflow lint job | actionlint's settings: each finding it ignores, with the reason |
| `zizmor.yml` | With the Workflow security job | zizmor's settings: every action by a full commit, but `dtolnay/rust-toolchain` ([ADR 0059](../docs/adr/0059-check-the-workflows-security-with-zizmor.md)). zizmor fails a `docker://` image with no tag, but not one named by a version tag without its digest: pin that by digest anyway, as the root's AGENTS.md says. The findings it ignores are ignored where they are found, each with its reason |
| `betterleaks.toml` | With the Secrets job, and the pre-commit hook of [CONTRIBUTING.md](../CONTRIBUTING.md#keep-secrets-out-of-commits) | Betterleaks' settings: its own rules, and the values that are no secret, each allowed by its exact text for the one rule that reports it, with the reason ([ADR 0061](../docs/adr/0061-scan-every-commit-for-secrets-with-betterleaks.md)) |
| `grype.yaml` | With the Docker image job of `pull-request.yml` | Grype's settings for the image scan of pull requests and `main`: each finding it ignores, with the reason. A release's scan reads none |
| `workflows/release.yml` | On a `v*` tag, and from Run workflow on one | Stops on any other ref. Checks that the push run of `ci.yml` passed on the tag's commit of `main`, with every check that the `main` ruleset requires, each from GitHub Actions, and that no migration of an earlier release changed, and that no signing key is a repository or organization secret, then, in the `release` environment, which only `v*` tags may use, publishes the image to the GitHub Container Registry, scanned and signed, with an SBOM and provenance ([run the image](../docs/guides/run-the-image.md), [ADR 0057](../docs/adr/0057-keep-the-signing-key-to-version-tags.md)). It publishes only after those checks ran in its own attempt: re-run the whole workflow, never only its failed jobs |
| `workflows/scorecard.yml` | On each push to `main`, and weekly | Scores how the repository guards its supply chain with OpenSSF Scorecard, publishes the score for the README's badge, and uploads what falls short to code scanning. It holds nothing ([ADR 0060](../docs/adr/0060-score-the-supply-chain-with-openssf-scorecard.md)) |
| `dependabot.yml` | Weekly | Proposes new digests for the base images, and new commits for the actions |

## Commands

Run them from the root.

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:9c4418bc0148f8d3cf6929762ee1315bf0f82f3fb77e2a37f1a6c77e88f7396a -->

| What | Command |
| --- | --- |
| Check the workflows' security, as CI does but offline | `docker run --rm -v "$PWD":/repo:ro -w /repo ghcr.io/zizmorcore/zizmor:1.33.1@sha256:ecd3ffe6158de1322e05a044ed43749bee12b1dccb7e1a7859bc6ac4b2a1c516 --min-severity low .`. Without a token, zizmor skips the online audits that CI runs with its job's token, which can only read. Don't hand it yours, which may reach more than this repository |
| Scan history for secrets, including merge resolutions and files with NUL bytes | `c=$(git rev-parse --path-format=absolute --git-common-dir); docker run --rm -v "$PWD":"$PWD":ro -v "$c":"$c":ro -w "$PWD" ghcr.io/betterleaks/betterleaks:v1.10.1@sha256:f345c1ac502abc51ec334c3d815ad18a79fb1509555fc4496b2cb88e760681b3 git . --config .github/betterleaks.toml --log-opts="--diff-merges=first-parent --text HEAD" --redact --no-banner --verbose`. Run again with <code>--log-opts="--diff-merges=first-parent HEAD"</code> so Betterleaks can open archives. It mounts the clone's git directory too, which a worktree keeps outside it |

<!-- /coderabbit-ai-generated:v1 -->

## Rules

- **Never push a tag, or run the release workflow, unless the maintainer asks.** What it publishes is public, and its signature stays in Sigstore's public log for good. The `release tags` ruleset lets only an admin create, move or delete a tag that matches `v*` or `v*/**/*`. A run on anything but a version tag stops before it builds.
- **Keep a signing key in the `release` environment's secrets alone**, never as a repository or organization secret, which a run on any branch can read and sign with. The release workflow publishes nothing while one is kept there. Never add a rule that lets a branch use the environment ([ADR 0057](../docs/adr/0057-keep-the-signing-key-to-version-tags.md)).
- **Pin every action by commit**, with its version in a comment: `uses: actions/checkout@<sha> # v7.0.1`. `dtolnay/rust-toolchain` is the one exception, as the root's AGENTS.md says: it has branches, not versions, so it is named `@stable` in jobs that ship nothing, or by commit where a job needs one toolchain ([ADR 0030](../docs/adr/0030-pin-scan-and-sign-the-image.md)).
- **Give each token the least it needs.**
  - The workflow's token can only read (`permissions: contents: read`). A job that needs more asks for it in its own `permissions`.
  - Every job of CI checks out with `persist-credentials: false`, so that the token is not on disk while dependencies' build scripts run, and Workflow security fails on a checkout that keeps it. The checkout of [`workflows/claude.yml`](workflows/claude.yml) is the one exception, ignored where it is, with its reason: its token can only read ([ADR 0059](../docs/adr/0059-check-the-workflows-security-with-zizmor.md)).
- **Give a new job of `commit.yml` or `pull-request.yml` a name that no other workflow's job has, and make it a required check** of the `main` ruleset, bound to GitHub Actions. The ruleset requires checks by name, and a skipped job counts as passed, so a job of the same name elsewhere could stand in for one that failed.
- **Each `run:` script passes shellcheck**, which the Workflow lint job runs. Split a list of arguments into an array with `read -ra`, and quote each variable.
- **Never put an event's text in `run:` with `${{ … }}`.** A title or a branch name becomes code there. Pass it through `env:`, and quote it. Never run a pull request's code from `pull_request_target`.
- **Never push a fork's commits to a branch here unless the maintainer asks.** The push runs their workflows, as they define them, with this repository's secrets.
- **Never ignore a zizmor finding to pass.** Fix the workflow. An ignore needs the maintainer's agreement, and a `# zizmor: ignore[<audit>]` comment within the lines zizmor names, with its reason beside it. `zizmor.yml` holds settings, never an ignore. When zizmor's image is updated, in `commit.yml` and in the command above, its new findings are fixed in the same pull request.
<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:8f67c484113b269d23dabf5bcd3bc646e6977b496b939dc2bd0039d6f902e8cf -->

- **Never allow a value in `betterleaks.toml`, or skip the Secrets job, to pass.** A secret that the job finds was pushed, and is public: rotate it, then take it out of the branch's history before it merges. If it reaches `main`, revoke or rotate it immediately and keep the check required on the protected history. The maintainer decides whether to resume delivery from a clean successor repository initialized from a snapshot with the exposed value removed. Require the same protections and Secrets check there before resuming delivery. Allow only a value shown to be no secret, by its exact text, for the one rule that reports it, with the maintainer's agreement and the reason beside it. Keep `--redact` wherever it runs in CI, whose logs anyone can read, and never run it with `--validation`, which sends what it finds to the service that issued it. When Betterleaks' image is updated, in both scan steps in `commit.yml`, in the hook of CONTRIBUTING.md and in the command above, its new findings are fixed in the same pull request ([ADR 0061](../docs/adr/0061-scan-every-commit-for-secrets-with-betterleaks.md)).

<!-- /coderabbit-ai-generated:v1 -->
- **Never lower the image scan's cutoff, or ignore a finding, to pass.** Update the base image or the crate. An ignore needs the maintainer's agreement, and its reason written beside it, in `grype.yaml`, which a release's scan does not read: a release never ignores one. Record it as a [known issue](../docs/product/known-issues.md), with the date it ends.
- **Never ignore an advisory in `deny.toml`, or widen what it allows, to pass.** Update the crate, or replace it. An ignore needs the maintainer's agreement, its reason, the issue that ends it, and an `expiry`, after which the advisory fails again. A licence joins `allow` only once the maintainer has read it ([ADR 0056](../docs/adr/0056-check-every-crates-advisories-and-licences.md)).
- **Never dismiss a CodeQL alert to pass, unless it is in code compiled only for tests.** The `main` ruleset holds a pull request while CodeQL reports on it an alert of high or critical security severity, or one of error severity. The rule does not apply to Dependabot pull requests analyzed by default setup.
  - An alert in code that ships is fixed, never dismissed.
  - An agent or the maintainer may dismiss an alert in code compiled only for tests: a `#[cfg(test)]` module, a module declared only under `#[cfg(test)]`, such as `modules/identity/application/src/testing.rs`, or a file under a crate's `tests/`. Check the line first, then dismiss it with reason `used in tests` and a comment that names the test and says why the value is not a real secret: `gh api -X PATCH "repos/{owner}/{repo}/code-scanning/alerts/N" -f state=dismissed -f dismissed_reason='used in tests' -f dismissed_comment='…'`.
  - Any other dismissal needs the maintainer's agreement, and its reason in the alert's comment.
  - A test takes a password from the shared constants where one fits, `PASSWORD` in `modules/identity/application/src/testing.rs` and in `server/tests/api/support.rs`, rather than writing a new literal, which CodeQL flags where it is written.
- **Keep `scorecard.yml` to the rules of api.scorecard.dev**, which otherwise rejects its results and fails the run: no `env` or `defaults`, no write permission for the whole workflow, `id-token: write` in the Scorecard job alone, and in it no container or service, a GitHub-hosted Ubuntu runner, and no step but `actions/checkout`, `actions/upload-artifact`, `github/codeql-action/upload-sarif`, `ossf/scorecard-action` and `step-security/harden-runner`: never a `run:` step.
- **Never dismiss a Scorecard alert without the maintainer's agreement.** They hold no pull request. Fix the practice where it is worth it; otherwise the maintainer may dismiss the alert as `won't fix`, with the reason in its comment ([ADR 0060](../docs/adr/0060-score-the-supply-chain-with-openssf-scorecard.md)).
- **The issue and pull request templates** ask for what a reviewer and an agent need. Keep their fields.
