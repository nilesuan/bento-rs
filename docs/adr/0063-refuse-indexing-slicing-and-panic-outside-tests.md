# 0063. Refuse indexing, slicing and `panic!` outside tests

- Status: accepted
- Date: 2026-12-13

## Context

A panic fails what it happens in:

- in a request, the client gets no answer, since no layer turns a panic into a response, and the request leaves no data point ([the observability plan](../product/observability-plan.md#what-is-not-measured));
- in a job's handler, the worker counts it as a failed try ([`server/src/jobs.rs`](../../framework/src/jobs.rs)), so a panic that every try meets kills the job;
- in a worker's loop, the loop ends, and the process fails its liveness probe ([`server/src/health.rs`](../../framework/src/health.rs)).

Clippy already refused `unwrap()` outside tests (rule 11), `todo!` and `dbg!`. Three common ways to panic were still open:

- `indexing_slicing`: `v[i]` and `v[a..b]` out of bounds, and any other `[…]` that can panic, such as a JSON value's;
- `string_slice`: `s[a..b]` on a `str`, which also panics inside a character;
- `panic`: `panic!` itself.

With all three at `warn`, `bd80914` had 72 sites in shipped code, 41 of them in the crates of the binary and 31 in xtask, and 787 in tests. Each of the 41 was in bounds by an invariant that the code around it kept.

`clippy.toml` can allow the first and the last in `#[test]` functions and `#[cfg(test)]` modules, but has no such option for `string_slice`. With both options on, 125 of the sites in tests remained: in helpers outside both, or slices of a `str`.

The alternatives:

- **A `#![warn(…)]` in each crate of the binary.** Tests need no allows, but the lints would sit outside the workspace's one table, and a new module would start without them.
- **Fix every site**, xtask and tests included: about 200 edits, where a panic is how a test fails, and xtask reads only the repository's own files.

## Decision

- **The root `Cargo.toml` sets `indexing_slicing`, `string_slice` and `panic` to `warn`** in `[workspace.lints.clippy]`, which CI's `-D warnings` makes errors. `clippy.toml` allows the first and the last in tests.
- **Shipped code says why it cannot panic.** It uses `get()`, `split_at_checked`, an iterator or a pattern, or `expect("why this cannot fail")` for a real invariant, as rule 11 says of `unwrap()`. A fix keeps what the code does: it adds no error that can never happen, and never turns an invariant into an error a client sees.
- **Code that ships nothing allows them, with a comment that says why:**
  - xtask, at its crate root: it reads only the repository's own files, and a panic fails the check that ran it;
  - each test crate whose helpers index, slice or panic, at its root;
  - `platform::testing` and identity's `testing`, helpers for tests outside `cfg(test)`, and the fake email API, which slices a `str` in tests.

## Consequences

- A project made from the template gets the lints with the root `Cargo.toml` and `clippy.toml`: its own shipped code must pass them, and a test crate whose helpers index or panic needs the same allow.
- Code that is safe by an invariant now shows it: in a form that cannot panic, or in an `expect` that names the invariant, where a reviewer can question it.
- Other panics stay possible: `expect`, `assert!`, `unreachable!`, arithmetic overflow in debug builds, and the dependencies'. The lints close the commonest ones in this code, not every one.
