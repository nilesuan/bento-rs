# 0023. Raise the minimum Rust version to 1.94.1, and check exactly that

- Status: superseded by [0079](0079-minimum-rust-1-95-0.md): the floor is 1.95.0, for object_store 0.14.3, and the rest of this decision is restated there
- Date: 2026-12-05

## Context

The workspace declared `rust-version = "1.94"`, the floor that sqlx 0.9 sets. Cargo's resolver 3 reads that floor. Of the releases a version requirement allows, it picks the newest one whose own `rust-version` fits.

The newest AWS SDK releases, `aws-config` 1.13.4 and `aws-sdk-sqs` 1.123.0, need Rust 1.94.1. So the build held `aws-config` at 1.8.18 and `aws-sdk-sqs` at 1.102.0, and missed every fix since ([DEBT-02](../product/tech-debt.md), RISK-04). [ADR 0020](0020-jobs-on-sqs.md) recorded the held releases: its SQS adapter uses "the releases that build on Rust 1.94".

CI's minimum-version job did not show the gap. It installed `dtolnay/rust-toolchain@1.94`, which gives the newest 1.94 patch release, 1.94.1. The floor the workspace declared, 1.94.0, was never built.

Alternatives:
- **Keep 1.94.** The SQS adapter keeps missing the SDK's fixes.
- **Raise the floor to the latest stable.** Nothing needs it today, and every developer and project would need that release before they could build.
- **Raise it to 1.94.1**, the patch release the SDK needs. Someone on 1.94.0 runs `rustup update`.

## Decision

- **The floor is 1.94.1.** `rust-version = "1.94.1"`. The AWS crates move to their newest releases: `aws-config` 1.13.4 and `aws-sdk-sqs` 1.123.0, with the `aws-smithy-*` crates they bring.
- **CI checks exactly the declared floor.** Its minimum-version job reads `rust-version` from `Cargo.toml` and installs that release, so the version declared is the version built. Raising the floor changes one line.
- **The job's name is stable.** "Minimum Rust version" carries no number, so raising the floor does not rename a check that branch protection requires.
- **When the floor moves again.** It moves when a dependency's fixes need a newer Rust, or at the maintenance plan's six-monthly review. Each raise is an ADR that supersedes this one.

## Consequences

- **The SDK's fixes reach the build.** That covers every release since `aws-config` 1.8.18 and `aws-sdk-sqs` 1.102.0. The lockfile also loses `http` 0.2 and `http-body` 0.4, which only the old SDK crates used.
- **No dependency waits on the floor.** After the update, `cargo update --dry-run --verbose` lists two crates behind their latest release, and neither is held back by Rust:
  - `base64` 0.23 is a new major version;
  - axum pins `matchit` to `=0.8.4`.
- **Rust 1.94.0 can no longer build the workspace.** `rust-toolchain.toml` selects the latest stable, so only someone who pinned 1.94.0 notices.
- **ADR 0020 stays accepted.** Its decision, jobs in SQS, is unchanged. Only its note on the held SDK releases is out of date, and this record replaces that note.
