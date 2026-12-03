# AGENTS.md

Instructions for AI coding agents working in this repository. Codex, Cursor, Copilot, Gemini and others read this file directly; Claude Code reads it through `CLAUDE.md`. Humans: it is also the fastest way in.

## What this is

bento-rs is a boilerplate for Rust APIs: a **modular monolith** shipped as one binary (`bento`), made of **clean-architecture modules**, serving **REST and GraphQL** from the same use cases. `users` and `orders` are example modules that show every pattern. New projects copy them, then delete them.

Stack: Rust 2024, axum 0.8, async-graphql 7, sqlx 0.9 with PostgreSQL, tokio, tracing.

## Commands

| What | Command |
| --- | --- |
| Build | `cargo build --workspace` |
| Test (no database needed) | `cargo test --workspace` |
| Test one crate (fast loop) | `cargo test -p orders-application` |
| Test everything, including Postgres | `docker compose up -d`, then `DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test --workspace -- --include-ignored` |
| Lint, exactly as CI does | `cargo clippy --workspace --all-targets -- -D warnings` |
| Format | `cargo fmt --all` |
| Architecture check (also part of `cargo test`) | `cargo xtask architecture` |
| Update the GraphQL schema snapshot | `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema` |
| Run the server | `docker compose up -d && cp .env.example .env && cargo run -p server` |
| Apply migrations and exit | `cargo run -p server -- migrate` |

Before you call a change done, run fmt, clippy and the tests. CI runs the same commands and rejects any failure.

## Where things are

```text
server/                  the binary and composition root
  src/modules.rs         wiring: which adapter implements each port
  src/app.rs             HTTP router, middleware, health probes
  src/graphql.rs         the GraphQL schema, merged from every module
  schema.graphql         GraphQL schema snapshot (generated, committed)
  tests/api/             end-to-end REST and GraphQL tests (in-memory adapters)
shared/kernel/           AppError and ErrorKind, Clock, PageRequest. No I/O.
shared/platform/         configuration (env vars), telemetry, Postgres pool and migration runner
shared/web/              problem-details errors, GraphQL error mapping, Json/Path/Query extractors
modules/<module>/
  contracts/             the module's public interface; the only crate other modules may use (optional)
  domain/                entities, value objects, domain errors and their codes, ports (traits)
  application/           use cases, one file each, bundled in <Module>UseCases
  infrastructure/        port implementations (Postgres and in-memory), migrations/, sqlx.toml
  api/                   REST routes (rest.rs), GraphQL resolvers (graphql.rs), wire types (dto.rs)
xtask/                   `cargo xtask architecture | rename`; the rules are in src/architecture.rs
docs/                    architecture, conventions, testing, guides, decision records (ADRs)
```

## Rules

The architecture test (`xtask/tests/architecture.rs`, part of `cargo test`), clippy and the schema snapshot enforce these. A failing check says how to fix the problem: fix the code, don't weaken the check. Changing a rule is an architecture decision and needs an ADR.

1. **Dependencies point inward.** Inside a module: `api → application → domain ← infrastructure`, and `application` may use its own `contracts`. The full table is in [docs/architecture.md](docs/architecture.md#the-dependency-rule).
2. **Inner layers stay pure.** `shared/kernel`, `contracts`, `domain` and `application` must not depend on axum, async-graphql, sqlx, tokio, tower or any other I/O crate. If you need I/O, define a trait (a port) in `domain` and implement it in `infrastructure`.
3. **Modules meet only through contracts.** When module A needs module B, B exposes a trait and plain data types in `modules/b/contracts`. A defines the port it needs, in its own terms, in `a/domain`. `a/infrastructure` implements that port on top of B's contract, and `server/src/modules.rs` connects them. The worked example is orders → users: `orders_domain::CustomerDirectory` → `orders_infrastructure::UsersCustomerDirectory` → `users_contracts::UserDirectory`.
4. **Modules own their data.** Each module has its own Postgres schema, which holds its tables and its migration history (`<module>._sqlx_migrations`, configured in `infrastructure/sqlx.toml`). Never query, join or add a foreign key to another module's tables.
5. **Only `server` picks implementations.** Use cases receive ports as `Arc<dyn Trait>`. Concrete types are chosen in `server/src/modules.rs`, nowhere else.
6. **One error type.** Ports and use cases return `kernel::AppError`. Each module's domain error enum converts into it, and that `From` impl defines the module's stable error codes (`users.email_taken`). Codes are part of the API: never change or reuse one that has shipped. For unexpected failures use `AppError::internal(source)`: the source is logged and the client only sees "internal error".
7. **Handlers are thin.** REST handlers and GraphQL resolvers parse the input, call one use case and map the result. Business rules live in the domain and the use cases.
8. **Use `web::{Json, Path, Query}`**, never axum's own extractors, so bad input gets the standard problem-details response. In resolvers, convert errors with `.map_err(graphql_error)`.
9. **REST and GraphQL stay in step.** Both use the same wire types from `api/src/dto.rs`, camelCase in both. A new use case usually gets a REST route and a GraphQL field.
10. **Migrations are append-only.** Never edit a migration that has been merged. Add a new one named `<UTC timestamp>_<description>.sql` (`date -u +%Y%m%d%H%M%S`).
11. **No `unwrap()` outside tests** (clippy enforces this). Use `?`, or `expect("why this cannot fail")` for real invariants.
12. **Every implementation of a port behaves the same.** When you change a port, update the Postgres and the in-memory adapter, with tests for both.

## Recipes

### Add a use case

1. **Domain**: add the behaviour to the entity. Add any new error variant together with its code in the `From<…Error> for AppError` impl. Add a port method if you need new data.
2. **Infrastructure**: implement new port methods in both `postgres.rs` and `memory.rs`. Add a migration if the schema changes.
3. **Application**: add `src/<verb_noun>.rs` with a `VerbNoun` struct, `new(…)` and `async fn execute(…) -> Result<_, AppError>`, plus unit tests that use the in-memory adapters. Register it in `<Module>UseCases`.
4. **API**: add a handler and route in `rest.rs`, a field in `graphql.rs` and wire types in `dto.rs`.
5. **Tests**: end to end in `server/tests/api/`. New SQL also gets Postgres tests in `infrastructure/tests/postgres.rs`.
6. If the GraphQL schema changed, run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema` and commit `server/schema.graphql`.

Walkthrough with code: [docs/guides/add-a-use-case.md](docs/guides/add-a-use-case.md).

### Add a module

Follow [docs/guides/add-a-module.md](docs/guides/add-a-module.md). In short: copy `modules/orders` and rename it, give it its own schema in `sqlx.toml`, register its crates in the root `Cargo.toml`, then wire it into `server/src/modules.rs`, `app.rs` and `graphql.rs`.

### Add a dependency

Add it to `[workspace.dependencies]` in the root `Cargo.toml` with a full version, then use `name.workspace = true` in the crate. Check that the layer may use it (rule 2).

## Definition of done

- `cargo fmt --all`, clippy with `-D warnings` and `cargo test --workspace` pass. If you touched SQL, the Postgres tests pass too.
- New behaviour has tests at the lowest level that can show it ([docs/testing.md](docs/testing.md)).
- `server/schema.graphql` is regenerated and committed if the GraphQL schema changed.
- Docs are updated when commands, rules, layout or behaviour change, including this file.
- Architectural decisions are recorded in [docs/adr/](docs/adr/).
- Commits follow Conventional Commits: `feat(orders): …`, `fix(users): …`.

## Don't

- Add a dependency to an inner layer to make something compile.
- Silence a lint with `#[allow(…)]` without a comment saying why.
- Edit `server/schema.graphql` by hand, or a migration that has been merged.
- Put business logic in handlers, resolvers or adapters.
- Commit `.env` or any secret.
- Mix unrelated changes in one pull request.
