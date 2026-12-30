# 0139. Pass over what people upload in the checks that read the working tree

- Status: accepted
- Date: 2026-12-25
- Amends [0031](0031-instructions-per-folder.md) and [0089](0089-check-that-markdown-links-resolve.md)
- Amended by [0200](0200-give-a-project-the-checks-as-a-package.md): a project that takes the checks as a package keeps its uploads in `data`, since it cannot change `UPLOADS`

## Context

Two checks of `cargo xtask architecture`, which `cargo test` runs, read the working tree, untracked files included. The one of the instruction files always does, since that is what an agent reads ([ADR 0031](0031-instructions-per-folder.md)). The one of the Markdown links does where git cannot list the files ([ADR 0089](0089-check-that-markdown-links-resolve.md)). Both passed over `.git`, `target`, `node_modules` and other checkouts, and reported any other folder that they could not read.

`data`, at the root, is where a server that runs from the checkout keeps what people upload: `FILES_LOCAL_DIR` is `data/files` unless it is set. Git ignores it. Since #415, only the server's user can enter the folders that the server makes there, and the [guide](../guides/run-the-image.md#2-run-it-with-docker) has a directory that is mounted in the container belong to user 65532, with mode 700. Where that directory is in the checkout, the first check failed for whoever else ran it, and said to make the folder readable, or to remove it. The second walked the same folders where git cannot list the files.

Alternatives:

- **Leave it.** The message then asks for what #415 stops, or for the uploads to be deleted.
- **Pass over every folder that cannot be read.** A folder of the repository's own that cannot be read would go unnoticed.
- **Read only the files that git tracks or does not ignore.** An agent also reads an instruction file that git ignores.

## Decision

Both checks pass over the folder `data` at the root (`skipped`, in [agents.rs](../../xtask/src/agents.rs)). A folder of that name elsewhere, such as a module's, is read as before.

## Consequences

- An `AGENTS.md` or a `CLAUDE.md` in the root's `data` is not checked. Nothing of the repository's belongs there, since git ignores it.
- A project that keeps uploads in another folder of its checkout names that in `UPLOADS`, beside `skipped`.
