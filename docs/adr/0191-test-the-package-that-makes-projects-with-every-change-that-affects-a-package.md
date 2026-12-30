# 0191. Test the package that makes projects with every change that affects a package

- Status: accepted
- Date: 2026-12-30
- Amends [0022](0022-check-what-a-change-affects.md), [0031](0031-instructions-per-folder.md), [0089](0089-check-that-markdown-links-resolve.md) and [0200](0200-give-a-project-the-checks-as-a-package.md): a change that affects any package affects `cargo-bento` too, and one to a file that a new project takes runs New project

## Context

[ADR 0022](0022-check-what-a-change-affects.md) has every change that affects a package affect the package in `xtask/` too, since its architecture test reads every package's manifest and migrations, whatever that package's name ([ADR 0200](0200-give-a-project-the-checks-as-a-package.md)). A change to a Markdown file outside every package, or to an instruction file, affects that package and nothing else ([ADR 0089](0089-check-that-markdown-links-resolve.md), [ADR 0031](0031-instructions-per-folder.md)).

Since #509 (`b61e25f`, 2026-12-30), [`cargo xtask affected`](../../xtask/src/affected.rs) does more. [docs/testing.md](../testing.md#what-ci-runs) said so, and no record did, until the review of #133 (T-08) found the gap on 2026-12-30:

- `cargo-bento`'s tests make projects of the repository's files, wherever they are, and look for each file that a project's files name. A change to any file can break them, a document's too.
- A pull request runs New project, the job that makes a project both ways ([ADR 0202](0202-start-a-project-from-a-recipe-that-each-release-holds.md)), only when its change touches what a project starts with or is built with. Among those files are `modules/AGENTS.md` and `modules/CLAUDE.md`, which a new project takes.

## Decision

- **Whenever a change affects a package, it affects `cargo-bento` too**, beside the package in `xtask/`. So a change to the docs, or to an instruction file, runs the tests of those two.
- **A change to a file that a new project takes, or that builds one, runs New project on a pull request.** `PROJECT_FILES`, in `xtask/src/affected.rs`, lists them, and a test of `cargo-bento` compares that list with the recipe, `cargo-bento/template/recipe.toml`. `main` runs New project for every change.

## Consequences

- A change to the docs waits for two packages' tests, not one. On 2026-12-30, on a checkout built before, `cargo test -p bento-checks -p cargo-bento` took 1 minute 37 seconds.
- An instruction file that a new project takes, such as `modules/AGENTS.md`, is checked as a project has it, so what it says has to hold there too ([cargo-bento/AGENTS.md](../../cargo-bento/AGENTS.md)).
- The comment in `commit.yml` that said a change to the docs checks `xtask` alone says this now.
