# AGENTS.md

Instructions for AI coding agents. Codex, Cursor, Copilot, Gemini and others read AGENTS.md files directly; Claude Code reads each through the `CLAUDE.md` beside it.

This file holds what applies everywhere. A folder with rules of its own has an AGENTS.md too, listed in [Where things are](#where-things-are): read it before you change a file in that folder. It adds to this file, and never overrides it ([ADR 0031](docs/adr/0031-instructions-per-folder.md)).

## What this is

bento-rs is a boilerplate for Rust APIs: a **modular monolith** shipped as one binary (`bento`), made of **clean-architecture modules**, serving **REST and GraphQL** from the same use cases.

- `identity`, `access`, `features`, `notifications`, `files`, `jobs` and `audit` are building blocks that projects keep: authentication, authorization, feature flags, email, uploads, background jobs and an audit log.
- `users` and `orders` are examples that show every pattern, including ownership and policies with conditions. New projects keep and extend `users`, and replace `orders` with their own modules.

Stack: Rust 2024, axum 0.8, async-graphql 7, sqlx 0.9 with PostgreSQL, tokio, tracing, OpenTelemetry (OTLP) and Sentry.

## Commands

| What | Command |
| --- | --- |
| Build | `cargo build --workspace` |
| Test (no database needed) | `cargo test --workspace` |
| Test one crate (fast loop) | `cargo test -p orders-application` |
| Test one module | `cargo test -p 'orders-*'` |
| Test what your change can affect, as CI does on each push | `if packages=$(cargo xtask affected); then [ -z "$packages" ] \|\| cargo test $packages; fi` (`--base <branch>` if it does not merge into `main`): xtask alone for the docs. Its stderr ends with how to run its integration tests |
| Test everything, as CI does on `main` | `docker compose up -d`, then `DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test --workspace -- --include-ignored` |
| Lint, exactly as CI does on `main` | `cargo clippy --workspace --all-targets -- -D warnings` |
| Format | `cargo fmt --all` |
| Architecture check | `cargo xtask architecture` |
| Prove the contracts in `verus!` blocks, as CI does | `cargo xtask prove` (`-p <crate>` for one) |
| Check new migrations against the rules, as CI does | `cargo xtask migrations` (`--base <branch>` if it does not merge into `main`) |
| Update the GraphQL and OpenAPI snapshots | `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- schema openapi` |
| Make `.env`, once | `cp .env.example .env && echo "AUTH_JWT_SECRET=$(openssl rand -base64 48)" >> .env` |
| Run the server | `docker compose up -d && cargo run -p server` |
| Apply migrations and exit | `cargo run -p server -- migrate` |
| Give a user a role, repair access, run the workers, read the emails, see the traces | [server/AGENTS.md](server/AGENTS.md#commands) |

CI runs the same commands and rejects any failure: on a branch, only for what your change can affect ([what CI runs](docs/testing.md#what-ci-runs)).

## Where things are

| Folder | What it holds | Before you change it, read |
| --- | --- | --- |
| `server/` | The binary and composition root: commands, wiring, bridges, router, end-to-end tests | [server/AGENTS.md](server/AGENTS.md) |
| `shared/` | `kernel`: what every module needs, such as `Actor`, `AppError` and the `Authorizer`, `FeatureFlags` and `Jobs` ports, with no I/O. `platform`: configuration, telemetry, databases, caches. `web`: what every API shares | [shared/AGENTS.md](shared/AGENTS.md) |
| `modules/` | The modules, each in layers: `contracts`, `domain`, `application`, `infrastructure`, `api` | [modules/AGENTS.md](modules/AGENTS.md) |
| `modules/identity/` | Authentication: sessions, tokens and their revocation, service accounts, identity providers | [modules/identity/AGENTS.md](modules/identity/AGENTS.md) |
| `modules/access/` | Authorization: policies, roles, groups, resource names; implements `Authorizer` | [modules/access/AGENTS.md](modules/access/AGENTS.md) |
| `modules/notifications/` | Email: an outbox, delivered over SMTP or a provider's API | [modules/notifications/AGENTS.md](modules/notifications/AGENTS.md) |
| `modules/features/`, `files/`, `jobs/`, `audit/` | Feature flags, uploads, background jobs, the audit log | modules/AGENTS.md |
| `modules/users/`, `orders/` | The examples | modules/AGENTS.md |
| `xtask/` | The checks, and what CI runs for a change | [xtask/AGENTS.md](xtask/AGENTS.md) |
| `docs/` | Architecture, conventions, testing, guides, decision records; `docs/product/`, the product's documents | [docs/AGENTS.md](docs/AGENTS.md) |
| `.github/` | Workflows, Dependabot, issue and pull request templates | [.github/AGENTS.md](.github/AGENTS.md) |

## Rules

The architecture test (`xtask/tests/architecture.rs`, in `cargo test`), `cargo xtask migrations`, `cargo xtask prove`, clippy, ast-grep and the snapshots enforce these. A failing check says how to fix the problem: fix the code, don't weaken the check. Changing a rule is an architecture decision and needs an ADR.

1. **Dependencies point inward.** Inside a module: `api → application → domain ← infrastructure`, and `application` may use its own `contracts`. The full table is in [docs/architecture.md](docs/architecture.md#the-dependency-rule).
2. **Inner layers stay pure.** `shared/kernel`, `contracts`, `domain` and `application` must not use axum, async-graphql, sqlx, tokio, tower or any other I/O crate, nor std's own I/O, such as `std::fs`. If you need I/O, define a trait (a port) in `domain` and implement it in `infrastructure`.
3. **Modules never depend on each other.** No crate of a module depends on a crate of another module, not even in tests: each module builds, tests and can be removed on its own, and only `server` sees them all. When module A needs module B, A declares the port it needs, in its own words, in `a/domain`; B offers what it has, a trait and plain data types, in `modules/b/contracts`; and a bridge in `server/src/bridges/a.rs` implements A's port with B's contract. A bridge translates and delegates, nothing more. The worked example is orders → users: `orders_domain::CustomerDirectory` ← `bridges::orders::UsersCustomerDirectory` → `users_contracts::UserDirectory`. What every module needs is a port in `shared/kernel` instead (`Authorizer`, `FeatureFlags`, `Jobs`), implemented by one module and handed to all by `server`.
4. **Modules own their data.** Each module has its own Postgres schema, which holds its tables and its migration history (`<module>._sqlx_migrations`, configured in `infrastructure/sqlx.toml`). Never query, join or add a foreign key to another module's tables: a module may have a database of its own (`<MODULE>_DATABASE_URL`). Postgres adapters take a `platform::database::Database`: write, and read what must be current, through `writer()`; read only what may lag a moment, such as lists, through `reader()`.
5. **Only `server` picks implementations.** Use cases receive ports as `Arc<dyn Trait>`. Concrete types are chosen in `server`, nowhere else: those that depend on configuration (the blob store, the email sender, the job queue) in `src/main.rs`, the rest in `src/modules.rs`.
6. **One error type.** Ports and use cases return `kernel::AppError`, except `EmailSender::send`, whose `DeliveryError` never reaches a client ([ADR 0034](docs/adr/0034-delivery-errors.md)). Each module's domain error enum converts into it, and that `From` impl defines the module's stable error codes (`users.email_taken`). Codes are part of the API: never change or reuse one that has shipped. For unexpected failures use `AppError::internal(source)`: the source is logged and the client only sees "internal error".
7. **Handlers are thin.** REST handlers and GraphQL resolvers parse the input, call one use case and map the result. Business rules live in the domain and the use cases.
8. **Use `web::{Json, Path, Query, Bytes}`**, never axum's own extractors, so bad input gets the standard problem-details response. In resolvers, convert errors with `.map_err(graphql_error)`.
9. **REST and GraphQL stay in step.** Both use the same wire types from `api/src/dto.rs`, camelCase in both. A new use case usually gets a REST route and a GraphQL field. Uploads go over REST only (`POST /api/v1/files`): a GraphQL request is JSON. A field that hashes or checks a password, or sends an email, takes `#[graphql(guard = "Costly")]` from `web`: an HTTP request runs one such field, as a REST request makes one call.
10. **Migrations are append-only, and keep the running release working.** Never edit, rename or delete a migration that has been merged, that is, one that is on `main`, which releases are built from. Until then, a migration may still change in its pull request, or in one stacked on it ([ADR 0027](docs/adr/0027-merged-means-on-the-default-branch.md)); say in the pull request that databases which ran the earlier version need that schema reset. Start a new one with `cargo xtask new-migration <module> <description>`, which names it `<UTC timestamp>_<description>.sql`. A migration runs while the previous release still serves, so it only adds, takes its locks with a timeout, and leaves removing things to a later release: follow "Change the database schema" in [modules/AGENTS.md](modules/AGENTS.md#change-the-database-schema). `cargo xtask migrations` checks this, and CI runs it.
11. **No `unwrap()` outside tests** (clippy enforces this). Use `?`, or `expect("why this cannot fail")` for real invariants.
12. **Every implementation of a port behaves the same.** When you change a port, update every adapter, and add checks to the port's contract (`infrastructure/tests/contract.rs`), which `kernel::contract_tests!` runs against each of them. A bridge is tested next to it, in `server/src/bridges/`, against the module it calls.
13. **Use cases authorize.** A use case that reads or changes data takes `actor: &Actor` first, and asks its `Authorizer` before it returns or changes anything, after only a feature check (rule 15) and, when policies test the resource's facts, loading it: `self.authorizer.authorize(actor, &ACTION.on(resource)).await?`, or `authorize_or_hide(actor, &request, NotFound)` for someone's data, so that others get its 404. Identity's flows that prove who the caller is, and use cases only the system or a bridge calls, are the exceptions ([ADR 0033](docs/adr/0033-who-authorizes.md)). `cargo xtask architecture` refuses one that takes the actor and never asks, unless above it: `// authorization: <reason>`. Take the acting user from the actor, never a request field. A caller may be a service account: use `actor.require_user()?` where it must be a person, such as an owner, and `actor.principal_id()` to record who acted. Handlers pass `CurrentActor`, resolvers `graphql_actor(ctx)`. Actions, resource types and condition keys are declared in the module's `domain/src/authorization.rs` (`MODULE_ACCESS`), with functions that name resources, by URN, with `kernel::urn` ([ADR 0029](docs/adr/0029-urn-resource-names.md)), never by hand. Who may do what is decided by policies, never by code that checks roles. See [docs/architecture.md](docs/architecture.md#security).
14. **Secrets stay secret.** Passwords, tokens and client secrets are stored only as hashes, except in the emails that carry a link: the notifications outbox keeps each email's body until it is sent or given up on. They are never logged, and never in a `Debug` output: types that hold one implement `Debug` by hand and redact it. An email's body counts, since it may carry a link with a token in it.
15. **Features are off by default.** Put behaviour behind a feature when it should reach users gradually, or be switched off without a deploy. A feature is a `kernel::Feature` declared in the module's `domain/src/features.rs` and listed in its `FEATURES`. The use case asks for it first, `self.features.require(actor, REORDER).await?`, so that while the feature is off for the caller the use case does not exist (`feature.unavailable`, 404). A feature is off until an admin turns it on, for everyone, a share of users or named users, and off whenever its rollout cannot be read. Nothing in code turns one on. Flags decide what is released, policies who may use it. Once a feature is on for everyone, delete it and its checks, and never reuse its name. See [docs/architecture.md](docs/architecture.md#feature-flags).
16. **Every primary key is made of UUIDs** ([ADR 0028](docs/adr/0028-uuid-primary-keys.md)). Use `id UUID PRIMARY KEY` with UUIDv7: the domain makes entity IDs as newtypes; adapters make IDs for rows the domain never shows, such as tokens. Only built-in roles and policies and identity provider users get derived UUIDv8 IDs. A link table is keyed by the IDs it links. Routes and policies use lookup values such as names or hashes, kept `NOT NULL UNIQUE`. `cargo xtask migrations` checks that keys use UUIDs.
17. **Prove what tests cannot cover.** When you write, or fix a bug in, pure code that decides who may do what, matches or reads what a caller sent, or computes a limit, state its contract in a `verus!` block of its `domain` crate and prove it, where Verus can: [how](docs/guides/prove-a-function.md), as access's `glob` does ([ADR 0091](docs/adr/0091-prove-what-tests-cannot-cover-with-verus.md)). After each change to code with a contract, `cargo xtask prove` and the crate's tests pass. The contract is the maintainer's: one on `main` changes only with their agreement. Never make a proof pass by promising less, adding a `requires` or moving code out of `verus!`: stop, and say what fails.

## Configure, without code

Settings connect [an identity provider](docs/guides/use-an-identity-provider.md) (Firebase, Auth0, Cognito, Entra ID, Okta, Keycloak), [an email provider](docs/guides/send-email.md), [a telemetry backend](docs/guides/observability.md), or [more than one instance](docs/guides/run-the-image.md#3-run-it-in-kubernetes). Another program calls the API as a [service account](docs/guides/call-the-api-from-another-service.md).

## Add a dependency

Add it to `[workspace.dependencies]` in the root `Cargo.toml` with a full version, then use `name.workspace = true` in the crate. Check that the layer may use it (rule 2).

## Definition of done

- `cargo fmt --all`, clippy with `-D warnings` and `cargo test --workspace` pass. If you touched SQL, the Postgres tests pass too, and so does `cargo xtask migrations`; if a crate with contracts, `cargo xtask prove`.
- New behaviour has tests at the lowest level that can show it ([docs/testing.md](docs/testing.md)).
- `server/schema.graphql` and `server/openapi.json` are regenerated and committed if the API changed.
- Docs are updated when commands, rules, layout or behaviour change, including this file and the AGENTS.md of the folder you changed.
- Architectural decisions are recorded in [docs/adr/](docs/adr/).
- A notable change has an entry in the Unreleased section of [CHANGELOG.md](CHANGELOG.md). A fix says what a project made from the template must change to get it.
- A change to the release's scope, risks, known issues or evidence updates its document in [docs/product/](docs/product/register.md).
- Commits follow Conventional Commits: `feat(orders): …`, `fix(users): …`.
- Every date and time is in UTC: `date -u +%F`, 07:16Z.
- Fix only CodeRabbit's Major and Critical findings, which block its approval, if they hold.

## Don't

- Add a dependency to an inner layer to make something compile.
- Silence a lint with `#[allow(…)]` without a comment saying why.
- Edit `server/schema.graphql` or `server/openapi.json` by hand, or a migration that is on `main`.
- Drop, rename or retype a column or table in the release whose code stops using it, or write `-- safe:` in a migration to quiet the check.
- Put business logic in handlers, resolvers or adapters.
- Commit `.env` or any secret.
- Name a base image, BuildKit, the SBOM generator or an action by a tag or a branch alone: pin it by digest or commit ([ADR 0030](docs/adr/0030-pin-scan-and-sign-the-image.md)). `cargo test` checks the workflows. Never lower the image scan's cutoff to pass CI.
- Decide who may do something in a handler or resolver, or trust a user id sent in a request to say who is acting.
- Build `Actor::system()` from anything a request sent.
- Make a long-lived access token, or an API key that skips the token endpoint, for a program. It signs in as a service account, with a client secret that expires and that it rotates. Never give a service account `admin` to make a 403 go away.
- Check a feature in a handler, resolver or adapter, or turn one on in code. Use cases ask `FeatureFlags`, and only admins turn features on.
- Use a feature to decide who may do something (that is what policies are for), or reuse the name of a removed feature: its old rollout would come back with it.
- Depend on another module's crate, even in a test. Declare a port in your module, and bridge it in `server/src/bridges/`.
- Call OpenTelemetry, Sentry or another vendor's SDK from a module's inner layers. Record with `tracing`, and let `platform::telemetry` decide where it goes.
- Record a secret or personal data in a log, a span or a metric: it reaches every backend.
- Page a list by offset or page number, or return a list that grows with use whole. Return a `Page`, read by keyset.
- Spawn a task from a use case or a handler for work that must happen. Queue a job: it is retried, survives restarts, and is kept for an admin when it dies.
- Mix unrelated changes in one pull request.
