# 0057. Keep the signing key to version tags, in an environment only they may use

- Status: accepted
- Date: 2026-12-11
- Amends [0030](0030-pin-scan-and-sign-the-image.md) and [0045](0045-test-in-tiers.md)

## Context

[ADR 0030](0030-pin-scan-and-sign-the-image.md) signs each image that a release publishes: without a key in a public repository, and in a private one with a key kept in the repository's secrets. [ADR 0045](0045-test-in-tiers.md) let Run workflow publish a trial from any branch, tagged `sha-<commit>`, once any run of `ci.yml` had passed on its commit. Issue #111 found three gaps:

- **A repository secret reaches a run on any branch of the repository.** Anyone who can push a branch can run a workflow there that signs any image with the key, annotated `ref=refs/tags/v0.1.0`, which the documented key check accepts, or that prints the key. A key signature proved only that someone with write access signed.
- **The documented keyless check had no end.** Its `--certificate-identity-regexp` stopped at `release\.yml@refs/tags/v`, and cosign matches a pattern anywhere in the identity, so it also accepted a tag such as `v1/x`. The `release tags` ruleset named only `refs/tags/v*`, and a ruleset's `*` does not match `/`. On 2026-12-09 it was widened to `refs/tags/v*/**/*` too, but a project that followed the new project guide still named only `v*`.
- **Run workflow on a branch published a signed image**, with no version tag and nobody's approval, as CodeRabbit noted on #102.

The options were:
1. keep the design, anchor the pattern, and document the key's limit. A key signature would still prove only that someone with write access signed;
2. an environment that holds the key, with the maintainer as its required reviewer. It keeps branch trials, each waiting for approval, but private repositories on GitHub Free, Pro or Team cannot have required reviewers, and those are the ones that sign with a key;
3. an environment that holds the key and that only `v*` tags may use.

The maintainer chose the third on 2026-12-09, with no branch trials for projects that sign without a key either, and kept Run workflow so that a tag can be run again.

## Decision

- **The `image` job of [`release.yml`](../../.github/workflows/release.yml) runs in the environment `release`.** Its one deployment rule lets only tags matching `v*` use it, so GitHub refuses, before its first step, a job on any other ref that names it. That holds for a job that names it with `deployment: false` too, which would use the environment's secrets without a deployment: on 2026-12-11, a probe on a throwaway branch had both refused, while a job that named no environment ran.
- **A signing key lives in that environment's secrets alone.** A job that names no environment reads the repository's and the organization's secrets, as a run on any branch does. A new job, `key-scope`, names none, and fails while `COSIGN_PRIVATE_KEY` or `COSIGN_PASSWORD` is set there; `image` needs it. The same probe, run again with a dummy `COSIGN_PRIVATE_KEY` in the repository's secrets, had it fail.
- **A private repository on GitHub Free** can have neither an environment with deployment rules nor environment secrets. It keeps its key in the repository's secrets, takes `environment: release` off `image`, and sets the repository variable `COSIGN_KEY_IN_REPOSITORY` to `accepted`, which lets `key-scope` pass with a warning. The variable counts only in a private repository, since every current plan gives a public one environments; `key-scope` cannot tell a private repository's plan, so once a project has environments it undoes the exception: it puts `environment: release` back on `image`, replaces the key with a new one in the environment, and deletes the repository's secrets and the variable. Anyone with write access can set that variable, so it turns a check off; it protects nothing.
- **Only a version tag's run publishes.** `checked` first fails, before it reads or builds anything, on a ref that is not a tag whose name starts with `v` and holds no `/`: what the environment's rule allows. The tag's commit must then be on `main`, and the run of `ci.yml` for its push there must have passed. A commit of another branch no longer counts any run of `ci.yml`. Run workflow stays, to run a tag again: `gh workflow run release.yml --ref v0.1.0`.
- **The documented keyless check ends at the tag's name:** `…release\.yml@refs/tags/v[^/]+$` ([run the image](../guides/run-the-image.md#1-check-the-image)).
- **The [new project guide](../guides/new-project.md#7-protect-the-repository)** names both tag patterns in the tag ruleset, and creates the environment, with its rule, before the workflow first runs: a run that names an environment that does not exist creates it, with no rules.

## Consequences

- A key signature means that a run on a `v*` tag made it, which only an admin can push, while no copy of the key is kept outside the environment. A key that was ever a repository or organization secret may have been copied: a project made from an earlier commit replaces it, in an order that lets no release sign with the old key once deployers trust the new one, and signs the images it may roll back to with the new key, taking their digests from a record that the old key cannot forge ([run the image](../guides/run-the-image.md#replace-the-signing-key)). It never trusts the old key again.
- What a tag's run does is decided by the workflow at its commit, which is on `main`, where whoever can merge can change it. That holds for keyless signatures too, and stays open: `main` asks for no review ([build and deployment](../product/build-and-deployment.md)).
- There are no branch trials. The first real run of the pipeline is a tag's, and a pre-release tag such as `v0.1.0-rc.1` is a release: it freezes the migrations it holds, and the documented checks accept its signature.
- A writer can still run a pipeline of their own on a branch, in a workflow that names no environment. Its keyless certificate names their branch, which the documented check refuses, and it reads no key.
- Admins may bypass the environment's rule, which is GitHub's default, as they may the tag ruleset.
- Each run of `image` writes a deployment record to the environment.
- A private repository on GitHub Free keeps the weakness, by setting the variable.
