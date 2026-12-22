# xtask

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. xtask holds the checks that make the rules code, and decides what CI runs.

| Command | Code | What it does |
| --- | --- | --- |
| `cargo xtask architecture` | `src/architecture.rs`, `src/authorization.rs`, `src/agents.rs`, `src/workflows.rs` | Checks the dependency rule, how migrations are named, where their history lives and that a build script watches them, that each use case asks its authorizer or names its exception, the AGENTS.md files, and that each workflow names the actions, reusable workflows and images it runs by commit or digest. `cargo test` runs it too |
| `cargo xtask migrations` | `src/migrations.rs` | Checks new migrations against the rules for a running release |
| `cargo xtask affected` | `src/affected.rs`, `src/integrations.rs` | Lists the packages a change can affect, and the integration tests it calls for, and says whether the image, the minimum Rust version and the fuzz targets must be checked |
| `cargo xtask integrations` | `src/integrations.rs` | Lists the integrations, the services that some tests need. With `--check`, checks that each ignored test is in a module named after its integration, ignored for its reason, and declared in its test binary's files, which xtask reads |
| `cargo xtask rename <name>` | `src/rename.rs` | Turns the template into a project |

- **A failing check teaches.** Its message says what is wrong, why, and how to fix it, with an example where one helps.
- **Changing what a check allows is an architecture decision.** Write the ADR first ([how](../docs/adr/README.md)). Never loosen a check to let a change through: fix the change.
- **An inner layer uses only the external crates on `INNER_CRATES`**, each with what it is for ([ADR 0082](../docs/adr/0082-list-the-external-crates-that-inner-layers-may-use.md)). A crate that does no I/O and brings no framework, itself or through the crates it brings, joins it in the pull request that needs it, with no ADR of its own: ADR 0082 decided for every such crate, which makes it an exception to writing the ADR first. Any other crate never joins, and an inner layer that needs one defines a port. `FRAMEWORK_CRATES` names crates known to bring I/O or a framework, and only picks the message.
- **Each rule is tested next to it**, on small fixtures. Test what it accepts, what it refuses, and the message it gives.
- **`affected` must not miss a file that a build reads**, or CI skips what a change can break:
  - a new input to every build, such as a configuration file, goes in `EVERYTHING`, and so do the settings of a check of every package, such as `deny.toml`;
  - an input that only the image's build, or its scan, reads goes in `IMAGE_FILES`;
  - an input that only the fuzz targets' build reads goes in `FUZZ_FILES`. A crate's `fuzz/` is one of its `TEST_DIRS`: a project of its own, which only its crate's targets use.
- **An integration's `files` narrow what a pull request runs**: a change to a listed file runs the tests of the integrations that list it, and no other's. List a file under each integration whose tests it can change, and leave it out when unsure: an unlisted file runs every integration whose tests are built from it, but for code, the binary's.
- **A new service is a new `Integration`**, with its service in `docker-compose.yml` and a health check there. Its tests are ignored with its reason, in a module named after it ([testing](../docs/testing.md#what-ci-runs)).
- **Ignored tests are read from the syntax** (`syn`): an `#[ignore]` on a function, or on an adapter of `kernel::contract_tests!`, which `ContractTests` parses. Change it with the macro's grammar. A test binary's files are read from the one its modules start from, down each `mod` to the file that rustc reads it from (`declared`), so a test's path is the one its declarations give it: in one build (`Build::Of`), as `--check` reads each binary, `cfg` and `cfg_attr` evaluated, or in any, as a change's selection reads them.
- **Use cases are read from the syntax** (`syn`), from each application crate's `src/lib.rs` down each `mod` (`declared`), as a build without `test` compiles them. An `async fn` that takes the caller's `Actor`, `pub` or a trait's method, asks its `Authorizer`, itself or through a call that the check follows, `self.f()`, `Self::f()`, `self.field.f()`, `f()` or `module::f()`, or names its exception above it: `// authorization: <reason>` ([ADR 0080](../docs/adr/0080-check-that-use-cases-authorize.md)). A use case that asks in a way the check does not follow is rewritten so that it does, never given the comment.
- **Workflows are read line by line**, without a YAML library: `jobs:`, each job, its `steps:` and each step, in block style. Where a job or a step may be, the check refuses what it does not read rather than guess, and a `uses:` passes only as a path here, a full commit or a digest ([ADR 0075](../docs/adr/0075-check-that-workflows-pin-what-they-run.md)). Pin a reference; never let one through.
- **`rename` rewrites every file that git tracks**, except those in `KEEP`, which describe the template itself.
