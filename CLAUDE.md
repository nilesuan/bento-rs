@AGENTS.md

## Claude Code notes

- Everything above comes from `AGENTS.md`, which every agent reads. A folder with rules of its own has an `AGENTS.md` too, and a `CLAUDE.md` beside it that imports it, so that Claude Code loads it when it reads a file in that folder. Edit the `AGENTS.md` files, never these, when a rule or command changes.
- For a quick loop, test the crate you are changing (`cargo test -p <crate>`), then run the full checks from "Definition of done" before you finish.
