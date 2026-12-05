# GitHub

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too.

| File | When it runs | What it does |
| --- | --- | --- |
| `workflows/ci.yml` | On every pull request, on a push to `main`, and from Run workflow | Asks `cargo xtask affected` what a change can affect. Then it runs format, lint, the tests with Postgres, S3, SQS, RabbitMQ and Redis, the migration check, the minimum Rust version, and the image's build, a start of its binary, and its scan ([what CI runs](../docs/testing.md#what-ci-runs)) |
| `workflows/release.yml` | On a `v*` tag | Publishes the image to the GitHub Container Registry, scanned and signed, with an SBOM and provenance ([run the image](../docs/guides/run-the-image.md)) |
| `dependabot.yml` | Weekly | Proposes new digests for the base images, and new commits for the actions |

- **Never push a tag, or run the release workflow, unless the maintainer asks.** What it publishes is public, and its signature stays in Sigstore's public log for good.
- **Pin every action by commit**, with its version in a comment: `uses: actions/checkout@<sha> # v7.0.1`. `dtolnay/rust-toolchain` is the one exception, as the root's AGENTS.md says: it has branches, not versions, so it is named `@stable` in jobs that ship nothing, or by commit where a job needs one toolchain ([ADR 0030](../docs/adr/0030-pin-scan-and-sign-the-image.md)).
- **Give each token the least it needs.**
  - The workflow's token can only read (`permissions: contents: read`). A job that needs more asks for it in its own `permissions`.
  - A job that builds what ships checks out with `persist-credentials: false`, so that the token is not on disk while it builds.
- **Never put an event's text in `run:` with `${{ … }}`.** A title or a branch name becomes code there. Pass it through `env:`, and quote it. Never run a pull request's code from `pull_request_target`.
- **Never lower the image scan's cutoff, or ignore a finding, to pass.** Update the base image or the crate. An ignore needs the maintainer's agreement, and its reason written beside it.
- **The issue and pull request templates** ask for what a reviewer and an agent need. Keep their fields.
