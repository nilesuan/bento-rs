# GitHub

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too.

| File | When it runs | What it does |
| --- | --- | --- |
| `workflows/commit.yml` | On each push to a branch other than `main`, and from `ci.yml` | Asks `cargo xtask affected` what the branch can affect since it left `main`. Then it checks that without services: format, lint, the tests that need no service, the migrations, unused dependencies (cargo-machete), the dependencies' advisories, licences and sources (cargo-deny, with the root's `deny.toml`), the workflows (actionlint and shellcheck) and the docs ([what CI runs](../docs/testing.md#what-ci-runs)) |
| `workflows/pull-request.yml` | On each pull request, and from `ci.yml` | Runs the integration tests the change calls for, with only their services, started from `docker-compose.yml`. When the dependencies or the toolchain change, it also checks the minimum Rust version. When those or the image's recipe change, it builds the image, starts its binary and scans it |
| `workflows/ci.yml` | On each push to `main`, and from Run workflow | Calls both of the others, on everything ([ADR 0045](../docs/adr/0045-test-in-tiers.md)) |
| `actionlint.yaml` | With the Workflow lint job | actionlint's settings: each finding it ignores, with the reason |
| `grype.yaml` | With the Docker image job of `pull-request.yml` | Grype's settings for the image scan of pull requests and `main`: each finding it ignores, with the reason. A release's scan reads none |
| `workflows/release.yml` | On a `v*` tag | Checks that the push run of `ci.yml` passed on the tag's commit of `main`, and that no migration of an earlier release changed, then publishes the image to the GitHub Container Registry, scanned and signed, with an SBOM and provenance ([run the image](../docs/guides/run-the-image.md)) |
| `dependabot.yml` | Weekly | Proposes new digests for the base images, and new commits for the actions |

- **Never push a tag, or run the release workflow, unless the maintainer asks.** What it publishes is public, and its signature stays in Sigstore's public log for good. The `release tags` ruleset lets only an admin create, move or delete a `v*` tag.
- **Pin every action by commit**, with its version in a comment: `uses: actions/checkout@<sha> # v7.0.1`. `dtolnay/rust-toolchain` is the one exception, as the root's AGENTS.md says: it has branches, not versions, so it is named `@stable` in jobs that ship nothing, or by commit where a job needs one toolchain ([ADR 0030](../docs/adr/0030-pin-scan-and-sign-the-image.md)).
- **Give each token the least it needs.**
  - The workflow's token can only read (`permissions: contents: read`). A job that needs more asks for it in its own `permissions`.
  - A job that builds what ships checks out with `persist-credentials: false`, so that the token is not on disk while it builds.
- **Give a new job of `commit.yml` or `pull-request.yml` a name that no other workflow's job has, and make it a required check** of the `main` ruleset, bound to GitHub Actions. The ruleset requires checks by name, and a skipped job counts as passed, so a job of the same name elsewhere could stand in for one that failed.
- **Each `run:` script passes shellcheck**, which the Workflow lint job runs. Split a list of arguments into an array with `read -ra`, and quote each variable.
- **Never put an event's text in `run:` with `${{ … }}`.** A title or a branch name becomes code there. Pass it through `env:`, and quote it. Never run a pull request's code from `pull_request_target`.
- **Never push a fork's commits to a branch here unless the maintainer asks.** The push runs their workflows, as they define them, with this repository's secrets.
- **Never lower the image scan's cutoff, or ignore a finding, to pass.** Update the base image or the crate. An ignore needs the maintainer's agreement, and its reason written beside it, in `grype.yaml`, which a release's scan does not read: a release never ignores one. Record it as a [known issue](../docs/product/known-issues.md), with the date it ends.
- **Never ignore an advisory in `deny.toml`, or widen what it allows, to pass.** Update the crate, or replace it. An ignore needs the maintainer's agreement, its reason, the issue that ends it, and an `expiry`, after which the advisory fails again. A licence joins `allow` only once the maintainer has read it ([ADR 0056](../docs/adr/0056-check-every-crates-advisories-and-licences.md)).
- **Never dismiss a CodeQL alert to pass.** The `main` ruleset holds a pull request while CodeQL reports on it an alert of high or critical security severity, or one of error severity. The rule does not apply to Dependabot pull requests analyzed by default setup. Fix the code. A dismissal needs the maintainer's agreement, and its reason in the alert's comment.
- **The issue and pull request templates** ask for what a reviewer and an agent need. Keep their fields.
