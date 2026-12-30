# 0007. An AI-first repository

- Status: accepted
- Date: 2026-12-04
- Amended by [0031](0031-instructions-per-folder.md): each folder with rules of its own has an AGENTS.md too, which adds to the root's, and a check keeps the files paired, linked and within Codex's budget
- Amended by [0045](0045-test-in-tiers.md): CI runs every Postgres test on `main`; a pull request runs those that its change calls for, and a push to a branch none

## Context

Most changes to projects built from this template are expected to be written by AI coding agents and reviewed by humans. Agents work best with explicit instructions, fast and deterministic feedback, and examples to copy. They work worst with tribal knowledge, slow or flaky checks, and rules that only exist in prose.

## Decision

- **One instruction file.** `AGENTS.md` holds the commands, the rules, the recipes and the definition of done. Most tools read it directly; `CLAUDE.md` imports it. Deeper material lives in `docs/`, linked from it.
- **Rules are code.** Each rule that can be checked is: the architecture test (layers, frameworks, migrations), clippy (`unwrap_used`, `-D warnings`), and the GraphQL schema snapshot. They run as part of `cargo test`, so agents don't need to remember extra commands.
- **Errors teach.** A failing check says what is wrong, why, and how to fix it, pointing at an example in the codebase where one helps.
- **Fast feedback.** The whole suite runs in seconds without a database, thanks to in-memory adapters. Postgres tests are opt-in locally and always run in CI.
- **Examples to copy.** Two complete modules show every pattern, including cross-module communication. The guides are worked examples that have been checked against the code.
- **Reasons are written down.** ADRs explain decisions, so agents don't undo them.
- **Work is specified up front.** The issue template asks for a goal, acceptance criteria and scope, which is what an agent needs as a prompt.

## Consequences

- Agents and newcomers become productive quickly, and mistakes are caught by machines, not reviewers.
- Docs must be kept current with the code; the definition of done includes updating them.
- Some rules (thin handlers, naming) cannot be checked mechanically and still rely on review.
