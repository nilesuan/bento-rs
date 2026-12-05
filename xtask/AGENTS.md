# xtask

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. xtask holds the checks that make the rules code, and decides what CI runs.

| Command | Code | What it does |
| --- | --- | --- |
| `cargo xtask architecture` | `src/architecture.rs`, `src/agents.rs` | Checks the dependency rule, how migrations are named and where their history lives, and the AGENTS.md files. `cargo test` runs it too |
| `cargo xtask migrations` | `src/migrations.rs` | Checks new migrations against the rules for a running release |
| `cargo xtask affected` | `src/affected.rs` | Lists the packages a change can affect, and says whether the image must be built |
| `cargo xtask rename <name>` | `src/rename.rs` | Turns the template into a project |

- **A failing check teaches.** Its message says what is wrong, why, and how to fix it, with an example where one helps.
- **Changing what a check allows is an architecture decision.** Write the ADR first ([how](../docs/adr/README.md)). Never loosen a check to let a change through: fix the change.
- **Each rule is tested next to it**, on small fixtures. Test what it accepts, what it refuses, and the message it gives.
- **`affected` must not miss a file that a build reads**, or CI skips what a change can break:
  - a new input to every build, such as a configuration file, goes in `EVERYTHING`;
  - an input that only the image's build reads goes in `IMAGE_FILES`.
- **`rename` rewrites every file that git tracks**, except those in `KEEP`, which describe the template itself.
