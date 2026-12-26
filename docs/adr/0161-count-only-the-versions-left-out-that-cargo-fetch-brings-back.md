# 0161. Count only the versions left out that `cargo fetch` brings back

- Status: accepted
- Date: 2026-12-26
- Amends [0114](0114-give-each-checkout-its-own-build-folder.md): `cargo xtask copy-dependencies` counts each version that it left out and that `Cargo.lock` names from a registry or from git, whose source is gone from Cargo's home, and no other

## Context

[ADR 0114](0114-give-each-checkout-its-own-build-folder.md) has `cargo xtask copy-dependencies` leave out a build whose source is gone, since Cargo deletes the source of a version that nothing has used for a month, and say "how many it left out, and that `cargo fetch` brings their sources back". It counted each package that it left out whole for that reason, and nothing else ([#384](https://github.com/nilesuan/bento-rs/issues/384)):

- It did not count a version that it left out beside one that it copied: with hashbrown 0.16.1 and 0.17.2 both in use, and the source of 0.16.1 gone, it copied 0.17.2 and said nothing of 0.16.1.
- It counted what `cargo fetch` never brings back: a version that `Cargo.lock` no longer names, whose build Cargo keeps (0114's Consequences), and a deleted folder outside the checkout, such as a path dependency's. So the line came back after its advice was followed, and would for ever.

A trial with real crates showed both. With the sources of hashbrown 0.16.1, a git dependency, a dropped crate and a deleted path dependency gone, the command said "left out: 3", for the last three. After `cargo fetch`, `cargo clean` in the other checkout and another copy, it said "left out: 2", for the dropped crate and the path dependency.

## Decision

- **The command counts each version that `Cargo.lock` names from a registry or from git, and that it left out because a source of it is gone from Cargo's home, and nothing else**, since `cargo fetch` puts the sources of those back. A source in `registry/src/<index>/<name>-<version>/` counts for that version, where `Cargo.lock` names it from a registry (`registry+` or `sparse+`). One in `git/checkouts/<repository>/<commit>/` counts for the package, where `Cargo.lock` names it from git at a commit that starts with that one.
- **Cargo's home** is `CARGO_HOME`, which rustup sets for what it runs, or else `.cargo` in the user's home, Cargo's default. Rustc names a source by the path that Cargo had, which may go through a link, so a source counts under that path to the home and under the real one.
- **What it copies and leaves out is unchanged**: only what it counts, and says. The line reads "left out: N versions that `Cargo.lock` names, whose source is gone", then the advice, without "If this checkout still uses them", since it does.
- It reads `Cargo.lock` a line at a time, as Cargo writes it: its `[[package]]` tables, and their `name`, `version` and `source`. `xtask` has no TOML reader, and adding one changes the root `Cargo.toml` and `Cargo.lock`, which has CI check every package.
- Not taken: `cargo metadata` with the dependencies, which names where each source is, but first puts back each one that is gone, as `cargo fetch` does; and running `cargo fetch` itself. Either would change Cargo's home unasked, and download what its cache lacks, in a command that only copies.

## Consequences

- The line counts what `cargo fetch` brings back, so it does not come back once its advice is followed. In the trial above, the command said "left out: 2", for hashbrown 0.16.1 and the git dependency, and said nothing after `cargo fetch`, `cargo clean` and another copy; the other checkout then compiled only its own crate.
- Left out without a word: a version that this checkout does not use, as `Cargo.lock` no longer names it, names it from git where its build read a registry or the other way round, or at another commit, or names it only as a patch that nothing uses; a deleted folder outside the checkout, which `cargo fetch` does not bring back; and a source in another home than the command's, as when `CARGO_HOME` changed since the build.
- A version that only the other checkout's `Cargo.lock` names, as on an older branch, is left out without a word too, and that checkout compiles it. `cargo fetch` there would bring its source back, but the command does not read that file.
- Registries are told apart by nothing but the name and version: a build from one counts where `Cargo.lock` names that version from another, whose source `cargo fetch` then brings back in its place, so the line comes back. Bento takes every crate from crates.io.
- A `Cargo.lock` laid out otherwise than Cargo writes it may count fewer.
- `counts_each_version_left_out_that_cargo_fetch_brings_back`, in `xtask/tests/copy_dependencies.rs`, plants each case, with Cargo's home through a link, and a `Cargo.lock` that ends with a patch, then with a package. It finds the home by `CARGO_HOME`, by `HOME` alone, with an empty `CARGO_HOME` and with a relative one; checks that the line goes once the sources are back; and checks the word for one version. The code before the change said "left out: 8" there, where 4 versions can be fetched.
