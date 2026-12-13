# GitHub

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too.

| File | When it runs | What it does |
| --- | --- | --- |
| `workflows/commit.yml` | On each push to a branch other than `main`, and from `ci.yml` | Asks `cargo xtask affected` what the branch can affect since it left `main`. Then it checks that without services: format, lint, the tests that need no service, the migrations, unused dependencies (cargo-machete), the dependencies' advisories, licences and sources (cargo-deny, with the root's `deny.toml`), the workflows (actionlint and shellcheck), their security (zizmor, with `zizmor.yml`) and the docs ([what CI runs](../docs/testing.md#what-ci-runs)) |
| `workflows/pull-request.yml` | On each pull request, and from `ci.yml` | Runs the integration tests the change calls for, with only their services, started from `docker-compose.yml`. When the dependencies or the toolchain change, it also checks the minimum Rust version. When those or the image's recipe change, it builds the image, starts its binary and scans it |
| `workflows/ci.yml` | On each push to `main`, and from Run workflow | Calls both of the others, on everything ([ADR 0045](../docs/adr/0045-test-in-tiers.md)) |
| `actionlint.yaml` | With the Workflow lint job | actionlint's settings: each finding it ignores, with the reason |
| `zizmor.yml` | With the Workflow security job | zizmor's settings: every action and image by a full commit or digest, but `dtolnay/rust-toolchain` ([ADR 0059](../docs/adr/0059-check-the-workflows-security-with-zizmor.md)). The findings it ignores are ignored where they are found, each with its reason |
| `grype.yaml` | With the Docker image job of `pull-request.yml` | Grype's settings for the image scan of pull requests and `main`: each finding it ignores, with the reason. A release's scan reads none |
| `workflows/release.yml` | On a `v*` tag, and from Run workflow on one | Stops on any other ref. Checks that the push run of `ci.yml` passed on the tag's commit of `main`, and that no migration of an earlier release changed, and that no signing key is a repository or organization secret, then, in the `release` environment, which only `v*` tags may use, publishes the image to the GitHub Container Registry, scanned and signed, with an SBOM and provenance ([run the image](../docs/guides/run-the-image.md), [ADR 0057](../docs/adr/0057-keep-the-signing-key-to-version-tags.md)) |
| `dependabot.yml` | Weekly | Proposes new digests for the base images, and new commits for the actions |

## Commands

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:3ef5e141af8f82ffc21a5f6cb24c096636b12cff751ec1dcd8a8cbc05457ee10 -->

To check the workflows' security as CI does, sign in with `gh auth login`, then run this from the repository root:

```bash
(
  GH_TOKEN=$(gh auth token) &&
  export GH_TOKEN &&
  docker run --rm --env GH_TOKEN -v "$PWD":/repo -w /repo ghcr.io/zizmorcore/zizmor:1.33.1@sha256:ecd3ffe6158de1322e05a044ed43749bee12b1dccb7e1a7859bc6ac4b2a1c516 --min-severity low .
)
```

<!-- /coderabbit-ai-generated:v1 -->

## Rules

- **Never push a tag, or run the release workflow, unless the maintainer asks.** What it publishes is public, and its signature stays in Sigstore's public log for good. The `release tags` ruleset lets only an admin create, move or delete a tag that matches `v*` or `v*/**/*`. A run on anything but a version tag stops before it builds.
- **Keep a signing key in the `release` environment's secrets alone**, never as a repository or organization secret, which a run on any branch can read and sign with. The release workflow publishes nothing while one is kept there. Never add a rule that lets a branch use the environment ([ADR 0057](../docs/adr/0057-keep-the-signing-key-to-version-tags.md)).
- **Pin every action by commit**, with its version in a comment: `uses: actions/checkout@<sha> # v7.0.1`. `dtolnay/rust-toolchain` is the one exception, as the root's AGENTS.md says: it has branches, not versions, so it is named `@stable` in jobs that ship nothing, or by commit where a job needs one toolchain ([ADR 0030](../docs/adr/0030-pin-scan-and-sign-the-image.md)).
<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:84a7b598653750ba655e5e1bdf5d39ef06618cb7eb622b7aa86fd53e832565cf -->

- **Give each token the least it needs.**
  - The workflow's token can only read (`permissions: contents: read`). A job that needs more asks for it in its own `permissions`.
  - Set `persist-credentials: false` on checkouts so the token is not on disk while dependencies' build scripts run. The checkout in [`workflows/claude.yml`](workflows/claude.yml) is the documented exception: it retains its read-only token ([ADR 0059](../docs/adr/0059-check-the-workflows-security-with-zizmor.md)).

<!-- /coderabbit-ai-generated:v1 -->
- **Give a new job of `commit.yml` or `pull-request.yml` a name that no other workflow's job has, and make it a required check** of the `main` ruleset, bound to GitHub Actions. The ruleset requires checks by name, and a skipped job counts as passed, so a job of the same name elsewhere could stand in for one that failed.
- **Each `run:` script passes shellcheck**, which the Workflow lint job runs. Split a list of arguments into an array with `read -ra`, and quote each variable.
- **Never put an event's text in `run:` with `${{ … }}`.** A title or a branch name becomes code there. Pass it through `env:`, and quote it. Never run a pull request's code from `pull_request_target`.
- **Never push a fork's commits to a branch here unless the maintainer asks.** The push runs their workflows, as they define them, with this repository's secrets.
- **Never ignore a zizmor finding to pass.** Fix the workflow. An ignore needs the maintainer's agreement, and a `# zizmor: ignore[<audit>]` comment within the lines zizmor names, with its reason beside it. `zizmor.yml` holds settings, never an ignore. When zizmor's image is updated, in `commit.yml` and in the command above, its new findings are fixed in the same pull request.
- **Never lower the image scan's cutoff, or ignore a finding, to pass.** Update the base image or the crate. An ignore needs the maintainer's agreement, and its reason written beside it, in `grype.yaml`, which a release's scan does not read: a release never ignores one. Record it as a [known issue](../docs/product/known-issues.md), with the date it ends.
- **Never ignore an advisory in `deny.toml`, or widen what it allows, to pass.** Update the crate, or replace it. An ignore needs the maintainer's agreement, its reason, the issue that ends it, and an `expiry`, after which the advisory fails again. A licence joins `allow` only once the maintainer has read it ([ADR 0056](../docs/adr/0056-check-every-crates-advisories-and-licences.md)).
- **Never dismiss a CodeQL alert to pass, unless it is in code compiled only for tests.** The `main` ruleset holds a pull request while CodeQL reports on it an alert of high or critical security severity, or one of error severity. The rule does not apply to Dependabot pull requests analyzed by default setup.
  - An alert in code that ships is fixed, never dismissed.
  - An agent or the maintainer may dismiss an alert in code compiled only for tests: a `#[cfg(test)]` module, a module declared only under `#[cfg(test)]`, such as `modules/identity/application/src/testing.rs`, or a file under a crate's `tests/`. Check the line first, then dismiss it with reason `used in tests` and a comment that names the test and says why the value is not a real secret: `gh api -X PATCH "repos/{owner}/{repo}/code-scanning/alerts/N" -f state=dismissed -f dismissed_reason='used in tests' -f dismissed_comment='…'`.
  - Any other dismissal needs the maintainer's agreement, and its reason in the alert's comment.
  - A test takes a password from the shared constants where one fits, `PASSWORD` in `modules/identity/application/src/testing.rs` and in `server/tests/api/support.rs`, rather than writing a new literal, which CodeQL flags where it is written.
- **The issue and pull request templates** ask for what a reviewer and an agent need. Keep their fields.
