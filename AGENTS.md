# AGENTS.md

Instructions for AI coding agents. Codex, Cursor, Copilot, Gemini and others read AGENTS.md files directly; Claude Code reads each through the `CLAUDE.md` beside it.

This file holds what applies everywhere. A folder with rules of its own has an AGENTS.md too, listed in [Where things are](#where-things-are): read it before you change a file in that folder. It adds to this file, and never overrides it.

## What this is

my-api is an API built on Bento, a framework for Rust APIs. It is a **modular monolith**: one binary (`my-api`), made of **clean-architecture modules**, serving **REST and GraphQL** from the same use cases.

- **This project's own code is here**: its modules, and the program that plugs them in. Say here what they are for.
- **Bento is a dependency**: Bento v0.5.0. It brings the modules `identity`, `access`, `features`, `notifications`, `files`, `jobs`, `audit` and `users`, the HTTP server, the workers and the commands. Its code is [on GitHub](https://github.com/nilesuan/bento-rs/tree/v0.5.0), and on this machine where Cargo keeps it.
- **Its documents hold for this project too**: [architecture](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md), [conventions](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/conventions.md), [testing](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/testing.md), [guides](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/README.md), [glossary](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/glossary.md) and [decision records](https://github.com/nilesuan/bento-rs/tree/v0.5.0/docs/adr). "ADR 0033", in any file here, is one of those records.
- **`orders` is an example**, which shows every pattern for you to copy, including ownership and policies with conditions. It goes once the project has modules of its own.

## Commands

| What | Command |
| --- | --- |
| Build | `cargo build --workspace` |
| Test (no database needed) | `cargo test --workspace` |
| Test one module | `cargo test -p '<module>-*'` |
| Test everything, as CI does | `docker compose up -d`, then `DATABASE_URL=postgres://my-api:my-api@localhost:5432/my-api cargo test --workspace -- --include-ignored` |
| Lint, exactly as CI does | `cargo clippy --workspace --all-targets -- -D warnings` |
| Format | `cargo fmt --all` |
| Architecture check | `cargo xtask architecture` |
| Check new migrations against the rules, as CI does | `cargo xtask migrations` |
| Write a module, a use case or a migration | `cargo xtask new-module <module>`, `cargo xtask new-use-case <module> <GetThing>` or `cargo xtask new-migration <module> <description>`, as [modules/AGENTS.md](modules/AGENTS.md) says |
| Update the GraphQL and OpenAPI snapshots | `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- schema openapi` |
| Make `.env`, once | `cp .env.example .env && for key in AUTH_JWT_SECRET APP_ENCRYPTION_KEY; do echo "$key=$(openssl rand -base64 48)" >> .env; done` |
| Run the server | `docker compose up -d && cargo run -p server` |
| Apply migrations and exit | `cargo run -p server -- migrate` |
| Seed data, give a role, repair access, run the workers, read emails, see traces | [server/AGENTS.md](server/AGENTS.md#commands) |
| Take a newer release of Bento | `cargo bento update`, as the skill [upgrading-bento](.agents/skills/upgrading-bento/SKILL.md) says |
| Find Bento's code and documents on this machine | `cargo metadata --format-version 1 \| grep -o '[^"]*/shared/kernel/Cargo.toml'` prints a file of theirs |

## Where things are

| Folder | What it holds | Before you change it, read |
| --- | --- | --- |
| `server/` | The program: its name, the project's modules, each plugged in by one file, and the end-to-end tests | [AGENTS.md](server/AGENTS.md) |
| `modules/` | The project's modules, each in layers: `contracts`, `domain`, `application`, `infrastructure`, `api` | [AGENTS.md](modules/AGENTS.md) |
| `xtask/` | What `cargo xtask` runs: Bento's checks and generators, nothing of the project's | This file |
| `.github/` | What CI runs, and Dependabot's settings | This file |
| `app.toml` | What runs beside REST: GraphQL and uploads, each off until a line turns it on | [Switches](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#switches) |
| `.agents/skills/` | How to do a job that takes more than one step: a skill for each, to read before you start on it | This file |
| `Dockerfile`, `docker-compose.yml`, `docker/` | The image to deploy, and the services to develop with | This file |

## Rules

The architecture test (`xtask/tests/architecture.rs`, in `cargo test`), `cargo xtask migrations`, `cargo xtask prove`, clippy and the snapshots enforce most of these. A failing check says how to fix the problem: fix the code, don't weaken the check.

Each is here in short, with the number that it has in [Bento's own rules](https://github.com/nilesuan/bento-rs/blob/v0.5.0/AGENTS.md#rules), which say more.

1. **Dependencies point inward.** Inside a module: `api → application → domain ← infrastructure`, and `application` may use its own `contracts` ([the full table](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#the-dependency-rule)).
2. **Inner layers stay pure.** `contracts`, `domain` and `application` do no I/O, through a crate, such as axum, async-graphql, sqlx or tokio, or through std. If you need I/O, define a trait (a port) in `domain` and implement it in `infrastructure`. Another crate that they need goes in `[workspace.metadata.bento.inner-crates]`, in the root `Cargo.toml`, with what it is for.
3. **Modules never depend on each other.** Not even in tests. When module A needs module B, A declares the port it needs, in its own words, in `a/domain`; B offers what it has, a trait and plain data types, in `modules/b/contracts`; and a bridge in `server/src/a.rs` implements A's port with B's contract ([how](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#talking-to-another-module)). What Bento's modules offer, `framework` passes on, such as `framework::users`. What every module needs is a port in `kernel` (`Authorizer`, `FeatureFlags`, `Jobs`).
4. **Modules own their data.** Each has its own Postgres schema. Never query, join or add a foreign key to another module's tables, Bento's included. Postgres adapters take a `platform::database::Database`: write, and read what must be current, through `writer()`; read only what may lag a moment, such as lists, through `reader()`.
5. **Only `server` and `framework` pick implementations.** Use cases receive ports as `Arc<dyn Trait>`. A module's adapters are chosen in its file in `server/src/`, and nowhere else.
6. **One error type.** Ports and use cases return `kernel::AppError`. A module's own error enum converts into it, and that `From` impl defines the module's error codes (`users.email_taken`). Codes are part of the API: never change or reuse one that has shipped. For unexpected failures use `AppError::internal(source)`: the source is logged and the client only sees "internal error".
7. **Handlers are thin.** REST handlers and GraphQL resolvers parse the input, call one use case and map the result. Business rules live in the domain and the use cases.
8. **Use `web::{Json, Path, Query, Bytes, Blocks}`**, never axum's own: bad input gets the standard problem, and a body takes no more than its size. In resolvers, convert errors with `.map_err(graphql_error)`.
9. **REST and GraphQL stay in step.** Both use the same wire types from `api/src/dto.rs`, camelCase in both. A new use case usually gets a REST route and a GraphQL field. A field that hashes or checks a password, or sends an email, takes `#[graphql(guard = "Costly")]` from `web`.
10. **Migrations are append-only, and keep the running release working.** Never edit, rename or delete one that is on `main`. A new one runs while the previous release still serves, so it only adds, takes its locks with a timeout, and leaves removing things to a later release: follow [modules/AGENTS.md](modules/AGENTS.md#change-the-database-schema).
11. **No `unwrap()` outside tests**. Use `?`, or `expect("why this cannot fail")` for real invariants.
12. **Every implementation of a port behaves the same.** When you change a port, update every adapter, and add checks to the port's contract (`infrastructure/tests/contract.rs`), which `kernel::contract_tests!` runs against each of them.
13. **Use cases authorize.** A use case that reads or changes data takes `actor: &Actor` first, and asks its `Authorizer` before it returns or changes anything: `self.authorizer.authorize(actor, &ACTION.on(resource)).await?`, or `authorize_or_hide(actor, &request, NotFound)` for someone's data, so that others get its 404. Take the acting user from the actor, never from a request field. Actions and resources are declared in the module's `domain/src/authorization.rs`. Who may do what is decided by policies, never by code that checks roles.
14. **Secrets stay secret.** Passwords, tokens and client secrets are stored only as hashes. They are never logged, and never in a `Debug` output.
15. **Features are off by default.** What should reach users gradually, or be switched off without a deploy, goes behind a `kernel::Feature`, which the use case asks for first: `self.features.require(actor, FEATURE).await?`. An admin turns it on, and nothing in code does. Once it is on for everyone, delete it and its checks, and never reuse its name.
16. **Every primary key is made of UUIDs**. Use `id UUID PRIMARY KEY` with UUIDv7. A link table is keyed by the IDs that it links.
17. **Prove what tests cannot cover.** Where one wrong answer of a pure function lets someone in or loses data, you may state its contract in a `verus!` block of its `domain` crate, and prove it ([how](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/prove-a-function.md)). Never make a proof pass by promising less.

## Definition of done

- `cargo fmt --all`, clippy with `-D warnings` and `cargo test --workspace` pass. If you touched SQL, the tests with Postgres pass too, and so does `cargo xtask migrations`.
- New behaviour has tests at the lowest level that can show it ([testing](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/testing.md)).
- `server/schema.graphql` and `server/openapi.json` are regenerated, never edited by hand, and committed if the API changed.
- README.md, this file and the AGENTS.md of the folder you changed are updated when commands, rules, layout or behaviour change.
- Commits follow Conventional Commits: `feat(billing): …`, `fix(server): …`.
- Every date and time is in UTC.

## Don't

- Add a dependency to an inner layer to make something compile.
- Silence a lint with `#[allow(…)]` without a comment saying why.
- Commit `.env` or any secret.
- Name a base image or an action by a tag or a branch alone: pin it by digest or commit.
- Build `Actor::system()` from anything a request sent.
- Make a long-lived access token, or an API key that skips the token endpoint, for a program. It signs in as a [service account](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/call-the-api-from-another-service.md).
- Record a secret or personal data in a log, a span or a metric: it reaches every backend.
- Spawn a task from a use case or a handler for work that must happen: queue a job.
- Change what Bento does by copying its code. A setting, a policy or a hook of `framework` may change it already; if none does, [ask for one](https://github.com/nilesuan/bento-rs/issues). Where that is not enough, and the person you work for agrees, `cargo bento take <package>` takes over the package that does it, and each update merges into the copy ([README.md](README.md)).
- Move one of Bento's packages by hand, or one of the crates that it shares with the project to an incompatible version: `cargo bento update` moves them together, with the files that belong to them ([README.md](README.md)).
