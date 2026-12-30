# 0031. Give each folder with rules of its own an AGENTS.md

- Status: accepted
- Date: 2026-12-05
- Amended by [0139](0139-pass-over-uploads-in-the-checks-of-the-working-tree.md): the check passes over the root's `data`, where a server that runs from the checkout keeps what people upload
- Amended by [0191](0191-test-the-package-that-makes-projects-with-every-change-that-affects-a-package.md): a change to an instruction file runs `cargo-bento`'s tests too, and one to `modules/AGENTS.md` or `modules/CLAUDE.md`, which a new project takes, runs New project

## Context

[ADR 0007](0007-ai-first-repository.md) put every instruction for agents in one file, `AGENTS.md`, which `CLAUDE.md` imports. By #28 that file had grown to 32,247 bytes, and most of it applied only to some folders. The recipes for work in a module took 14 KB, and a change to a workflow or a document needed none of them.

The file was also near a limit. Codex reads the AGENTS.md files from the repository's root down to the folder it starts in, and by default stops after 32 KiB in all ([Codex's docs](https://learn.chatgpt.com/docs/agent-configuration/agents-md)). The one file was 98% of that, so no folder could add a line of its own.

Tools load a folder's own file in different ways:

- **Claude Code** reads `CLAUDE.md` files ([Claude Code's docs](https://code.claude.com/docs/en/memory)).
  - It loads one in a subfolder when it reads, writes or edits a file there. A file that one imports loads with it, and its path is relative to the importing file.
  - It reads `AGENTS.md` itself only where no `CLAUDE.md` is in the folder or above it. This repository has one at the root.
  - Its VS Code extension was reported not to load subfolders' files at all ([issue 24987](https://github.com/anthropics/claude-code/issues/24987), closed for inactivity without a fix).
- **Codex** loads the files from the root down to the folder it starts in, the nearest last, and none below that folder.
- **Other tools** vary, and their support for files in subfolders has changed from one version to the next.

Three alternatives were weighed:

- **One file**, as before. It fills Codex's budget, and every agent reads all of it for any change.
- **Separate documents for people and agents**, such as `docs/ai` and `docs/human`. Two copies of the same rules drift apart, and an agent that reads only its own copy misses the decision records.
- **Each tool's own rules files**, such as `.cursor/rules`, `.github/instructions` and `.claude/rules`. Each tool would need a copy of every rule.

## Decision

- **The root's AGENTS.md holds what applies everywhere:**
  - what this is, the commands, and the map of folders;
  - the numbered rules, which keep their numbers, since other documents cite them;
  - what configuration changes without code;
  - the definition of done, and the Don't list.
- **A folder with rules of its own has an AGENTS.md.** It adds to the root's file and never overrides it, and it links to it at its top. There are nine:
  - `modules/`, with the recipes for work in a module;
  - `modules/identity/`, `modules/access/` and `modules/notifications/`, with what their code must keep true;
  - `server/`, `shared/`, `xtask/`, `docs/` and `.github/`.

  A project's module gets one when it has rules of its own.
- **Each AGENTS.md has a CLAUDE.md beside it that imports it** (`@AGENTS.md`), so that Claude Code loads it. The instructions stay in the AGENTS.md, which every tool can read.
- **The root's file links to every other one**, in "Where things are", and tells an agent to read the one for a folder before it changes a file there. That covers a tool that loads only the root's file, or only the nearest one.
- **The files from the root down to any folder fit in Codex's 32 KiB, together.**
- **A check keeps all of this true.** `cargo xtask architecture`, which `cargo test` runs, fails when:
  - an AGENTS.md has no CLAUDE.md beside it that imports it, outside a code block, or a CLAUDE.md has no AGENTS.md beside it;
  - a folder's CLAUDE.md holds more than the import, since what it said would reach Claude Code alone and escape the 32 KiB count. The root's may say more, as it has since ADR 0007;
  - the root's file does not link to a folder's file, or links to one that is gone;
  - a folder's file does not link back to the root's;
  - the files on the way to a folder hold more than 32 KiB;
  - a folder or an instruction file cannot be read. That is reported with the rest, and the check reads the working tree, untracked files included, since that is what an agent reads.

  `cargo xtask affected` sends a change to one of these files to xtask's tests, which run the check, and to nothing else.

## Consequences

- The root's file went from 32,247 bytes to 15,907. With `modules/AGENTS.md`, the files on the way to a module hold 28,556 bytes, which leaves 4,212 for the module's own file.
- An agent reads the rules that apply everywhere, and the instructions for the folder it changes, but not every other folder's recipes.
- Instructions are now in ten files instead of one. A change to a rule goes to the file of the folder it is about, and the definition of done says so.
- Whether a tool loads a folder's file by itself depends on the tool and its version. The root's table is the fallback, and it works only if the agent follows it.
- In this repository, Claude Code's command line was seen loading `modules/CLAUDE.md`, and `modules/AGENTS.md` through it, when a file in `modules/identity/` was edited. Other tools were not tried.
