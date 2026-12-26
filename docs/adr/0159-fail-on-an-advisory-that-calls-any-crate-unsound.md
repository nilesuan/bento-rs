# 0159. Fail on an advisory that calls any crate unsound, as on a vulnerability

- Status: accepted
- Date: 2026-12-26
- Amends [0056](0056-check-every-crates-advisories-and-licences.md): an advisory that calls a crate unsound fails for every crate in the graph, where it failed only for a crate that a workspace crate depends on itself

## Context

[ADR 0056](0056-check-every-crates-advisories-and-licences.md) has the Dependencies job, and since [ADR 0066](0066-rescan-the-released-image-and-mains-crates-every-week.md) the weekly Advisories run, check every crate that cargo resolves against RustSec's advisories with cargo-deny. Its decision named what fails: a vulnerability, whatever its severity, a yanked version, and an unmaintained crate that a workspace crate depends on itself. It left out the advisories that RustSec marks `informational = "unsound"`.

An unsound advisory reports undefined behaviour that safe code can reach. RustSec files many memory-safety bugs that way: 251 of the 1,671 advisories in its database on 2026-12-24 are unsound, 190 of them with a fixed version. RUSTSEC-2026-0486, for one, says that rustix's xattr functions mark bytes as initialized when nothing wrote them, fixed in 1.1.6.

cargo-deny 0.22.3 gives the unmaintained and the unsound advisories a scope, `workspace` by default for both, and `deny.toml` set only `unmaintained = "workspace"`. With that scope, cargo-deny skips every crate that no workspace crate depends on directly, without a word (its `src/advisories.rs`, the `continue 'krate` of the scope's match; the default in `src/advisories/cfg.rs`). Most of the graph is outside it. Only async-io, polling, tcp-stream and tempfile depend on rustix, so Dependencies would have passed RUSTSEC-2026-0486 had it come out while `Cargo.lock` held rustix 1.1.5 (#418). A vulnerability, a notice and any other advisory have no scope: they fail for every crate.

## Decision

- **`deny.toml` sets `unsound = "all"`.** An advisory that calls a crate unsound fails for any crate in the graph, as a vulnerability does, in the Dependencies job and the weekly Advisories run alike.
- **`unmaintained` stays `workspace`.** An unmaintained advisory names no flaw, and `"all"` would fail today on chrono, which only object_store brings in (RUSTSEC-2026-0543, [ADR 0157](0157-let-scorecard-skip-an-accepted-advisory-until-a-date.md)). Changing that is a decision of its own.
- **The comment over `[advisories]` names each kind of advisory that fails, and for which crates.**
- **An unsound advisory with no fix to take is handled as a vulnerability is**: the crate is updated or replaced, or the advisory is ignored with the maintainer's agreement, its reason, the issue that ends it and its expiry ([`.github/AGENTS.md`](../../.github/AGENTS.md)).

## Consequences

- No crate in `Cargo.lock` has an unsound advisory today: `cargo deny --locked check advisories` passes with the change, against RustSec's database as of 2026-12-24 (`bc59f0e`), and so did the Dependencies job of pull request #478, in run [51959481846](https://github.com/nilesuan/bento-rs/actions/runs/51959481846). With a copy of that database that holds a made-up unsound advisory for polling 3.12.0, and `db-path` set to the copy, `cargo deny --frozen check advisories` passes without the change and fails with it. `--locked` alone would fetch the database again, and drop the made-up advisory.
- An unsound advisory on a crate deep in the graph now fails CI on the push that brings it, and `main` within a week, at the weekly Advisories run. Where its fix is a release that the crates depending on it cannot take yet, such as a new major version, the way out is an ignore with its expiry until they can.
- A project built on Bento adds `unsound = "all"` under `[advisories]` in its own `deny.toml`.
