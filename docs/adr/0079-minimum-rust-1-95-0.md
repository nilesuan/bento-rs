# 0079. Raise the minimum Rust version to 1.95.0, for object_store 0.14.3

- Status: accepted
- Date: 2026-12-22
- Supersedes [0023](0023-minimum-rust-1-94-1.md)

## Context

[ADR 0023](0023-minimum-rust-1-94-1.md) set the floor, the `rust-version` of `Cargo.toml`, at 1.94.1, which the AWS SDK crates need, and said when it moves: when a dependency's fixes need a newer Rust, or at the maintenance plan's six-monthly review, each raise an ADR that supersedes it. Of the releases a version requirement allows, Cargo's resolver 3 picks the newest one whose own `rust-version` fits the floor.

object_store 0.14.3, published on 2026-12-13, needs Rust 1.95, where 0.14.2 needed 1.85. So the build held object_store, the S3 client of the files module's adapter, at 0.14.2. On `main` at `aa2a5f7`, `cargo update --dry-run --verbose` left four crates behind their latest release, and held one of them for Rust: `Unchanged object_store v0.14.2 (available: v0.14.3, requires Rust 1.95)`. That is the case that RISK-04 of the [risks](../product/risks.md) describes. As the two releases' sources on crates.io show, and [its changelog](https://github.com/apache/arrow-rs-object-store/blob/v0.14.3/CHANGELOG.md) lists:

- **A short read fails.** The adapter's `get` ([`s3.rs`](../../modules/files/infrastructure/src/s3.rs)) collects the body with `GetResult::bytes`. In 0.14.2 that returned what came, so a body that ended before its range did, as one retried after a dropped connection can, gave fewer bytes than the object holds, as if they were all of it. 0.14.3 fails such a read: `expected N bytes, got M`. The check applies only when the body is collected, not to a stream.
- **Other fixes reach the adapter's calls too.** On every request, a `501 Not Implemented` is no longer retried, and a request that cannot be signed, such as with a session token that is not a valid header value, fails with an error, where 0.14.2 panicked. The adapter's `delete` goes through object_store's `delete_stream`, which sends S3 a delete of many objects, `DeleteObjects`, with one key. S3 may answer that, as it may a copy or the completion of an upload, with `200 OK` and an error in the body. 0.14.2 retried any `200 OK` whose body held the word `InternalError` or `SlowDown`, even in a key's name, and failed when its retries ran out; 0.14.3 takes a body for an error only when its root is `<Error>`, and returns a key's own error at once, for the `files:DeleteContent` job to try again. Its other S3 fixes, the same check on the copy of a multipart upload's part among them, are to calls that the adapter does not make, such as listing, copying, and conditional or multipart uploads.
- **S3 reads one more setting.** `AmazonS3Builder::from_env` reads `AWS_USE_DUALSTACK_ENDPOINT`, as the AWS SDKs do, where 0.14.2 ignored it. Set to `true`, without `FILES_S3_ENDPOINT`, it sends the requests to S3's dual-stack endpoint. Set to a value that is not a boolean, it fails the store's build, so that with `FILES_STORAGE=s3` no command but `migrate` starts, where the AWS SDKs warn and ignore it.
- **humantime is gone.** 0.14.3 keeps a copy of the code it used, and no longer depends on the crate, which RustSec lists as unmaintained (RUSTSEC-2026-0542). Only object_store brought it into `Cargo.lock`. cargo-deny passed it, since [`deny.toml`](../../deny.toml) fails on an unmaintained crate only when a workspace crate depends on it itself (`unmaintained = "workspace"`), but OpenSSF Scorecard counted it as a vulnerability, as #176 records. object_store still needs chrono, which RustSec lists as unmaintained too (RUSTSEC-2026-0543).

Rust 1.95.0 came out on 2026-04-16, seven months before the latest stable, 1.100.1, of 2026-11-27.

The options, as #176 weighed them:

1. keep 1.94.1, and with it 0.14.2's bugs and humantime, at least until the six-monthly review;
2. raise the floor to 1.95.0 now, and take object_store 0.14.3;
3. wait for the six-monthly review, which has no date, and raise the floor then, to what it chooses.

The second was taken, as #176 proposed: ADR 0023's first reason to raise the floor applies, and the maintainer had asked for each such choice to take the proposed option.

## Decision

- **The floor is 1.95.0.** `rust-version = "1.95.0"`, the release that object_store 0.14.3 needs. The root `Cargo.toml` requires object_store `0.14.3`, so that no lockfile resolves 0.14.2 again. `cargo update -p object_store` took it, and changed only crates that object_store depends on.
- **CI checks exactly the declared floor.** Its minimum-version job reads `rust-version` from `Cargo.toml` and installs that release, so the version declared is the version built. Raising the floor changes one line.
- **The job's name is stable.** "Minimum Rust version" carries no number, so raising the floor does not rename a check that the `main` ruleset requires.
- **When the floor moves again.** It moves when a dependency's fixes need a newer Rust, or at the maintenance plan's six-monthly review. Each raise is an ADR that supersedes this one.

The last three restate ADR 0023's, which hold as they were.

## Consequences

- **0.14.3's fixes reach the build.** A read from S3 whose body is shorter or longer than its range now fails, as an internal error, where it returned what came. Two tests of the adapter show it, against an S3 on 127.0.0.1 that cuts the body of a 10-byte object off after 5 bytes, then sends too little or too much of the rest: on 0.14.2, the read returned 7 or 12 bytes. #57 would stream file contents through the `BlobStore` port: a streamed read would not get the check, and would need its own.
- **The lockfile changes in six crates, and holds no humantime.** humantime 2.4.0 leaves it, and quick-xml moves from 0.41.0 to 0.42.0. object_store brings a second version of four crates: lock_api 0.5.0, parking_lot 0.13.0 and parking_lot_core 0.10.0, which need Rust 1.95 too, and redox_syscall 0.9.5, beside lock_api 0.4.14, parking_lot 0.12.5, parking_lot_core 0.9.12 and redox_syscall 0.5.18, which other crates keep. `deny.toml` makes a duplicate a warning (`multiple-versions = "warn"`), not a failure.
- **chrono stays**, for object_store alone, until object_store drops it.
- **No dependency waits on the floor.** After the update, `cargo update --dry-run --verbose` lists three crates behind their latest release, and none is held back by Rust:
  - `base64` 0.23 and `syn` 3 are new major versions;
  - axum pins `matchit` to `=0.8.4`.
- **Rust 1.94 can no longer build the workspace.** After object_store and the three crates it brings that need 1.95, the AWS SDK crates need the most, 1.94.1. A project on a tracking toolchain, such as the `stable` of `rust-toolchain.toml`, gets 1.95.0 or later with `rustup update`. One pinned to an older release, in `rust-toolchain.toml`, CI or a Dockerfile, changes the pin: `rustup update` leaves a pinned version as it is.
- **ADR 0023 is superseded**, and stays as written. What named it as the floor's record now names this one.
