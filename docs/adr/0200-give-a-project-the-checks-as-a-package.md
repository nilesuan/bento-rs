# 0200. Give a project the checks as a package

- Status: accepted
- Date: 2026-12-29
- Amends [0022](0022-check-what-a-change-affects.md): the package that every change affects is the one in `xtask/`, whatever its name
- Amends [0106](0106-generate-modules-and-use-cases-from-templates.md): the templates are built into the package, and `new-module` writes a project's first module too
- Amends [0117](0117-ship-bento-as-packages.md): `bento-checks` is built, and the tests of a project's program name a sixth package, `bento-testing`
- Amends [0134](0134-plug-modules-in-through-one-trait.md): `[workspace.metadata.bento]` holds what `cargo bento` keeps in a project, beside `inner-crates`
- Amended by [0191](0191-test-the-package-that-makes-projects-with-every-change-that-affects-a-package.md): `cargo-bento` is affected by every change that affects a package too

## Context

[ADR 0117](0117-ship-bento-as-packages.md) has a project take Bento as packages, and its `xtask` run Bento's checks in a few lines. But `cargo xtask` was a program for this repository alone. It gave each crate its role by its folder here, read the kernel's source in `shared/kernel/`, found the generators' templates in `xtask/templates/`, and sent whoever broke a rule to a file of `docs/`. A project has its program, its modules and its `xtask`. Cargo keeps the rest elsewhere.

The ways to give a project the checks:

1. **Each project keeps a copy of `xtask/`**, as one made from a clone does. No later fix or rule reaches it, which is what ADR 0117 is to end.
2. **Each developer installs a program**, such as `cargo bento check`. Its version may be another than that of the project's Bento, and differ from one machine to the next, and `cargo test` cannot run it.
3. **The project's own `xtask` calls a library**, of the same release as the rest of its Bento.

## Decision

- **The checks and the generators are the package `bento-checks`**, a library that code calls `checks`. Its folder stays `xtask/`. A project's `xtask` is a package of two files: `src/main.rs` calls `checks::main()`, which is all of `cargo xtask`, and `tests/architecture.rs` calls `checks::architecture::check(&checks::workspace_root())`, so that `cargo test` runs the checks. The commands are the same here and there.
- **A crate of the workspace has its role by its folder, as before, and a package of Bento's from outside it by its name**, whether it comes from git, a registry or a path: `bento-kernel` is the kernel, and so on. The rules between the roles are the same, so a project's domain that names `bento-platform` is refused, as one is here.
- **A project's crates name six of Bento's packages, each where its role may**: `bento-kernel`, `bento-platform`, `bento-web` and `bento-framework`; `bento-testing`, only in the tests of `server`; and `bento-checks`, only in `xtask`. Any other is refused, in tests too, such as `bento-users-domain`: ADR 0117 promises nothing of it, so any release may change it. The message says what to use instead: what `framework` passes on, behind a port of the module's own.
- **A package that a project has taken over is a crate of its workspace**, in the folder that it has here, which gives it its role. It may name what it names here, whether that has been taken over too or comes from outside.
- **Where a check reads a package's source, it reads it where Cargo keeps it**, as the check that use cases ask their authorizer ([ADR 0080](0080-check-that-use-cases-authorize.md)) does the kernel's. For a package from git or a registry, it asks Cargo where that is, which fetches what is not there yet.
- **The templates are built into the package**, and a new module has a place in a manifest that names none yet. `new-module` refuses the names of Bento's own modules, which every project has, and a root manifest that lacks a crate which a module takes from it.
- **Where a message, or what a generator writes, names a file of Bento's that the project does not have**, such as a guide, it links to the file on GitHub, as the release of the checks has it.
- **`[workspace.metadata.bento]` holds what `cargo bento` keeps in a project**: where its Bento comes from, in `release`, `rev` or `path`, and what its maker answered, in `answers`. The check refuses any other key but `inner-crates`, since a misspelt one would do nothing, and not say so. `cargo xtask rename` leaves the names of the table and of the command as they are.

Rejected besides:

- **A role in each package's own metadata**, which would need no list of names. `cargo metadata --no-deps`, which fetches nothing, does not show that of a package from outside, and six names are few to keep.
- **Letting a project name any package**, with a word in the docs on which of them are promised. It would build on what the next release may change, and learn of it from a build that fails.

## Consequences

- A fix to a check reaches a project with the release that it takes. So does a new rule, which its code may break: that is a breaking change, for the upgrade guide.
- **A project cannot change a check**, but for the crates that it lists in `inner-crates`. Two other lists hold Bento's own alone, for now. `EXCEPTIONS` has the merged migrations that break a rule newer than they are: with one of a project's, `cargo xtask migrations --all`, which CI runs on `main`, would fail there for good, so the first release that adds such a rule has to give projects a list of theirs. `INTEGRATIONS` has the services that ignored tests need ([ADR 0045](0045-test-in-tiers.md)): `cargo xtask integrations --check` refuses a project's test that needs another service, until projects may list theirs too.
- **The commands count on what `cargo bento new` writes**: `cargo xtask` is an alias in `.cargo/config.toml`, and the generators add to `server/src/lib.rs`, to its tests and to the root manifest where these have the places that they have here.
- `xtask/tests/project.rs` lays out a project from this repository's files, outside its workspace, and runs the checks and the generators there, with the example module and without. It compiles nothing: that what they write in a project compiles is for the demo project that CI is to make with `cargo bento new`.
- `cargo test -p xtask` is `cargo test -p bento-checks` here, and stays as it was in a project.
