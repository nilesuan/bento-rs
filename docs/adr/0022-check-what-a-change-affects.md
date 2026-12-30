# 0022. Check only what a change can affect

- Status: accepted
- Date: 2026-12-05
- Amended by [0045](0045-test-in-tiers.md): each push checks what needs no service, a pull request adds the integration tests its change calls for, and the image is built on a pull request only when the dependencies, the toolchain or its recipe change
- Amended by [0089](0089-check-that-markdown-links-resolve.md): a change to a Markdown file outside every package affects `xtask`, whose architecture test checks its links, and nothing else
- Amended by [0106](0106-generate-modules-and-use-cases-from-templates.md): a change to `shared/`, to `server/`, or to the commands that write a module and a use case tries again what they write
- Amended by [0141](0141-let-no-pull-request-choose-its-checks-or-get-a-token.md): CI checks everything when a change touches what `xtask` is built from, and the jobs that ask it restore no cache
- Amended by [0191](0191-test-the-package-that-makes-projects-with-every-change-that-affects-a-package.md): `cargo-bento` is affected whenever a package is, beside the package in `xtask/`
- Amended by [0200](0200-give-a-project-the-checks-as-a-package.md): the package that every change affects is the one in `xtask/`, whatever its name, which is `bento-checks` here

## Context

Teams own modules. Until now, CI checked the whole workspace on every pull request, whatever changed. It linted, tested and built all 38 packages, and built the Docker image. A fix to the users module waited for the SQS and RabbitMQ contract suites, and a change to the docs waited for the image. In run 47364609118, the test job took 4 minutes 8 seconds, 2 minutes 47 seconds of them compiling, and the image took 7 minutes 21 seconds.

The workspace can already answer what a change affects:
- each module is a set of crates ([0002](0002-layers-as-crates.md));
- no module depends on another ([0014](0014-independent-modules.md));
- Cargo knows every package's dependencies.

A change reaches only the package that holds it and the packages built from it. Only `xtask` reads files outside its own package: every manifest, and every module's migrations.

One thing does not change: the deployable is one binary holding every module ([0001](0001-modular-monolith.md)). `server` links every module, so a change to any module affects `server`. Its API tests run, and the image is built again. A build recompiles only the crates that changed and those built from them, as long as it has a cache: on a developer's machine, and in Docker's cache mounts on one machine. CI's image build starts on an empty runner each time.

Alternatives:
- **Check everything, always.** It is the simplest, and every push to `main` still does it. But its cost grows with each module, and each team waits for the others' tests.
- **Path filters in the workflow, one per module.** They copy the dependency graph by hand, go stale when a dependency is added, and must also map every shared crate.
- **A third-party tool, such as guppy's determinator.** It is more precise, since it also follows feature changes. But it adds a dependency and its configuration, for a rule that fits in a short xtask module.
- **Bazel or Buck2**, which cache and test per target. They are the most precise, but add a second build system to learn and maintain beside Cargo.
- **A repository or a deployable per team.** Teams could release on their own, at the cost that [0001](0001-modular-monolith.md) declined. The modules' boundaries keep that path open.

## Decision

`cargo xtask affected` chooses the packages from the files that differ from a base, and from Cargo's metadata ([affected.rs](../../xtask/src/affected.rs)):

- **Code changes.** A file belongs to the deepest package directory that holds it. A change to a package's code affects the package and every package built from it, directly or not, through normal and build dependencies. Code is anything but the package's `tests/`, `benches/` and `examples/`. Every package with a dev-dependency on one of those is affected too.
- **Test changes.** A change to a package's tests affects that package alone.
- **Shared build files.** A change to a file every build reads affects everything. Those files are the root `Cargo.toml`, `Cargo.lock`, the toolchain file, `.cargo/`, Clippy's and rustfmt's settings, and the workflows.
- **Other files.** A file outside every package, such as the docs, affects nothing.
- **xtask.** Whenever a package is affected, `xtask` is too, since its architecture test reads every manifest and migration.
- **The image.** It is built again when `server` is built from changed code, when the Dockerfile or `.dockerignore` changes, or when everything is affected.

How CI uses it:
- **On a pull request**, the "What changed" job runs it against the merge commit's first parent, which is the base branch.
- **The other jobs** pass `-p` for each affected package to clippy, to the tests with every service, and to the minimum Rust version check. Formatting is checked for the whole workspace whenever the lint job runs.
- **A job with nothing to check** is skipped.
- **A push to `main`, or Run workflow on any branch,** checks everything.

## Consequences

- **A change to one module** checks the crates built from the changed one, plus `server` and `xtask`. A change to a users use case selects 4 of 38 packages. The other modules' libraries still compile, because `server` links them, but their tests are neither built nor run.
- **The users selection, measured** on a developer's machine after a fresh checkout, with dependencies already built:

  | | Full workspace | Users selection |
  |---|---|---|
  | Test binaries | 55 | 10 |
  | Build | 14 seconds | 9 seconds |
  | Tests | 42 seconds, 591 tests | 7 seconds, 119 tests |

  CI has not run such a selection yet. A pull request that changes the workflow checks everything.
- **Skipped work.** A change to tests skips the image. A change to the docs skips every job but "What changed".
- **The image is still the slowest job.** It holds every module, so a change to any module rebuilds it, and CI compiles it in release mode from nothing. Keeping the image's compiled dependencies between runs would shorten it. That is a separate decision.
- **What branch protection must require.** A skipped job counts as passed, so when branch protection is set, it must require "What changed" as well as the four other checks. Otherwise a failure there would let a pull request merge unchecked.
- **`main` is the safety net.** It checks everything, so a dependency that the rule misses shows up there, after the merge. A package must not read files outside its own directory, such as with `include_str!` of a shared file, unless the rule learns about them.
- **Features can differ under `-p`.** Cargo then unifies features over the selected packages only, so a selection can build a crate with fewer features than the whole workspace does. A crate that compiled only thanks to a feature another package enabled then fails, which shows a missing feature in its manifest.
- **The Rust build cache.** Only a run that checks everything saves it, so that a partial run never stores an incomplete cache under a lockfile's key. A pull request that leaves `Cargo.lock` alone restores the cache that `main` saved.
