# xtask

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. xtask holds the checks that make the rules code, and decides what CI runs.

| Command | Code | What it does |
| --- | --- | --- |
| `cargo xtask architecture` | `src/architecture.rs`, `src/agents.rs` | Checks the dependency rule, how migrations are named and where their history lives, and the AGENTS.md files. `cargo test` runs it too |
| `cargo xtask migrations` | `src/migrations.rs` | Checks new migrations against the rules for a running release |
| `cargo xtask affected` | `src/affected.rs`, `src/integrations.rs` | Lists the packages a change can affect, and the integration tests it calls for, and says whether the image and the minimum Rust version must be checked |
| `cargo xtask integrations` | `src/integrations.rs` | Lists the integrations, the services that some tests need. With `--check`, checks that each ignored test is in a module named after its integration, ignored for its reason, and declared in its test binary's files, which xtask reads |
| `cargo xtask rename <name>` | `src/rename.rs` | Turns the template into a project |

<!-- coderabbit-ai-generated:v1 -->

<!-- coderabbit-ai-generated-section:v1:cd53f41293827dd36c486045e0e577d65f8a0a8ebb90c90e6c741e57e980e916 -->

- **A failing check teaches.** Its message says what is wrong, why, and how to fix it, with an example where one helps.
- **Changing what a check allows is an architecture decision.** Write the ADR first ([how](../docs/adr/README.md)). Never loosen a check to let a change through: fix the change.
- **Each rule is tested next to it**, on small fixtures. Test what it accepts, what it refuses, and the message it gives.
- **`affected` must not miss a file that a build reads**, or CI skips what a change can break:
  - a new input to every build, such as a configuration file, goes in `EVERYTHING`;
  - an input that only the image's build reads goes in `IMAGE_FILES`.
- **An integration's `files` narrow what a pull request runs**: a change to a listed file runs the tests of the integrations that list it, and no other's. List a file under each integration whose tests it can change, and leave it out when unsure: an unlisted file runs every integration whose tests are built from it. The binary tests do not follow shared application code, but an unlisted helper in `server/tests/` can be used by a binary test target and calls for those tests.
- **A new service is a new `Integration`**, with its service in `docker-compose.yml` and a health check there. Its tests are ignored with its reason, in a module named after it ([testing](../docs/testing.md#what-ci-runs)).
- **Ignored tests are read from the syntax** (`syn`): an `#[ignore]` on a function, or on an adapter of `kernel::contract_tests!`, which `ContractTests` parses. Change it with the macro's grammar. A test binary's files are read from the one its modules start from, down each `mod` to the file that rustc reads it from (`declared`), so a test's path is the one its declarations give it.
- **`rename` rewrites every file that git tracks**, except those in `KEEP`, which describe the template itself.

<!-- /coderabbit-ai-generated:v1 -->
