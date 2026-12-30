# 0056. Check every crate's advisories, licences and sources

- Status: accepted
- Date: 2026-12-09
- Amends [0030](0030-pin-scan-and-sign-the-image.md)
- Amended by [0066](0066-rescan-the-released-image-and-mains-crates-every-week.md): a weekly run checks `main`'s crates against RustSec's advisories, so that one published after `main`'s last push fails within a week
- Amended by [0159](0159-fail-on-an-advisory-that-calls-any-crate-unsound.md): an advisory that calls a crate unsound fails for every crate in the graph, as a vulnerability does, where it failed only for a crate that a workspace crate depends on itself
- Amended by [0213](0213-ask-postgres-for-a-post-quantum-key-exchange.md): one crate fails by its name, ring, since it has no post-quantum key exchange

## Context

[ADR 0030](0030-pin-scan-and-sign-the-image.md) scans the image for high and critical vulnerabilities that have a fix, in Debian's packages and in the crates compiled into the binary. It left out the crates outside the binary, such as those that only the tests and the build use, the vulnerabilities below high, and licences ([RISK-05](../product/risks.md)). Dependabot's alerts watch `main` only, and read GitHub's database. On 2026-12-07, a check by hand found RUSTSEC-2026-0649 and RUSTSEC-2026-0650 in serde_json 1.0.154, which `Cargo.lock` held. No alert reported them, since GitHub's database had neither; #73 updated serde_json to 1.0.157. Nothing checked licences, so a crate under a licence that a project cannot ship would have merged unnoticed.

The alternatives were (issue #69):
- cargo-audit, which checks RustSec's advisories, but no licences or sources;
- GitHub's dependency review, which sees only what a pull request adds, takes licences from a third party, and lets an unknown licence pass;
- cargo-deny through its own action, which downloads its binary with no checksum, or built from source at each run with `cargo install`.

## Decision

- **The Dependencies job of [`commit.yml`](../../.github/workflows/commit.yml) runs `cargo deny --locked check`** on each push that can affect a package, and on each push to `main`. It checks every crate that cargo resolves for the workspace, for every platform, with every feature and the dev-dependencies, against [`deny.toml`](../../deny.toml):
  - **advisories:** RustSec's database, fetched at each run. A vulnerability fails, whatever its severity. So do a yanked version, and an unmaintained crate that a workspace crate depends on itself;
  - **licences:** each crate's licence is one of the 11 in `allow`, which today's crates use. They are one list, not the rare ones as exceptions for the crates that use them today. Any other licence fails, so a crate under a new one waits for the maintainer's review;
  - **bans:** a crate in more than one version is reported, and does not fail;
  - **sources:** crates.io only. A crate from another registry, or from a git repository, fails.
- **cargo-deny 0.22.3 is installed by `taiki-e/install-action`, pinned by commit.** It checks the release's sha256 against its manifest, and `fallback: none` keeps it from building or downloading anything else.
- **An ignore needs the maintainer's agreement, its reason, and its `expiry`**, as an ignore of the image scan does ([`.github/AGENTS.md`](../../.github/AGENTS.md)). Once that date passes, the advisory fails again. The first is RUSTSEC-2026-0543, chrono is unmaintained: until #114 replaces it, and at the latest until 2027-03-09.
- **`deny.toml` is in `EVERYTHING`** ([`xtask/src/affected.rs`](../../xtask/src/affected.rs)). It belongs to no package, so a change to it alone checks every package, this job included.
- **No schedule.** A schedule on `ci.yml` would rerun every job, the image's build and scan included, to learn what the next push learns.
- **The job is a required check of the `main` ruleset**, named "Dependencies", as each job of `commit.yml` is.

## Consequences

- A known advisory, a licence not in `allow`, or a crate from outside crates.io fails CI on the push that brings it, before it merges.
- An advisory published later fails at the next push to `main`, and at the next push to a branch that affects a package. An unchanged `main` learns of it at its next push; meanwhile, Dependabot's alerts cover the advisories that GitHub's database has.
- So does a crate that its author yanks, until `Cargo.lock` moves off it. serde 1.0.229, yanked on 2026-12-08, failed this check's first run, and #113 moved to 1.0.230.
- A new crate under one of the 11 licences, even a rare one such as `CDLA-Permissive-2.0`, passes without a review. A new licence needs a pull request that adds it to `allow`, which the maintainer reviews.
- Projects made from the template copy `deny.toml` and the job, so the allow list becomes theirs.
- Still not covered:
  - the licences' notices, which a project that distributes the binary or the image must ship ([register](../product/register.md));
  - vulnerabilities below high in Debian's packages: only the image scan reads those, and it fails on high and critical alone.
