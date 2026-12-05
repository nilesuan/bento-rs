# AGENTS.md

Instructions for AI coding agents working in this repository. Codex, Cursor, Copilot, Gemini and others read this file directly; Claude Code reads it through `CLAUDE.md`. Humans: it is also the fastest way in.

## What this is

bento-rs is a boilerplate for Rust APIs: a **modular monolith** shipped as one binary (`bento`), made of **clean-architecture modules**, serving **REST and GraphQL** from the same use cases.

- `identity` (authentication: sign-up, sign-in, sessions, email verification, password reset, and service accounts that programs sign in as, with client secrets that expire; or an identity provider's tokens, such as Firebase, Auth0, Cognito, Entra ID or Okta, over OpenID Connect), `access` (authorization: IAM-style policies, attached to roles, groups, users and service accounts), `features` (feature flags: every feature is off until an admin turns it on), `notifications` (email through an outbox, over SMTP or a provider's API: Mailgun, Mailchimp Transactional, SendGrid, Postmark, Resend), `files` (uploads: records in Postgres, contents in a directory or S3) and `jobs` (background jobs: retries with backoff, and dead jobs for admins) are building blocks that projects keep.
- `users` and `orders` are examples that show every pattern, including ownership and policies with conditions. New projects keep and extend `users`, and replace `orders` with their own modules.

Stack: Rust 2024, axum 0.8, async-graphql 7, sqlx 0.9 with PostgreSQL, tokio, tracing, OpenTelemetry (OTLP) and Sentry.

## Commands

| What | Command |
| --- | --- |
| Build | `cargo build --workspace` |
| Test (no database needed) | `cargo test --workspace` |
| Test one crate (fast loop) | `cargo test -p orders-application` |
| Test one module | `cargo test -p 'orders-*'` |
| Test what your change can affect, as CI does on a pull request | `if packages=$(cargo xtask affected); then [ -z "$packages" ] \|\| cargo test $packages; fi` (`--base <branch>` if it does not merge into `main`). A change that affects nothing, such as one to the docs, tests nothing |
| Test everything, including Postgres, S3, SQS, RabbitMQ and Redis | `docker compose up -d`, then `DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test --workspace -- --include-ignored` |
| Lint, exactly as CI does on `main` | `cargo clippy --workspace --all-targets -- -D warnings` |
| Format | `cargo fmt --all` |
| Architecture check (also part of `cargo test`) | `cargo xtask architecture` |
| Check new migrations against the rules, as CI does | `cargo xtask migrations` (`--base <branch>` if it does not merge into `main`) |
| Update the GraphQL schema snapshot | `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema` |
| Make `.env`, once | `cp .env.example .env && echo "AUTH_JWT_SECRET=$(openssl rand -base64 48)" >> .env` |
| Run the server | `docker compose up -d && cargo run -p server` |
| Apply migrations and exit | `cargo run -p server -- migrate` |
| Run only the background workers (jobs, email) | `cargo run -p server -- work` |
| Give a user a role (the first admin) | `cargo run -p server -- grant-role ada@example.com admin` |
| Repair access after a lockout | `cargo run -p server -- attach-policy admin AdministratorAccess`, or `detach-policy <role> <policy>` |
| Read the emails the server sent | <http://localhost:8025> (Mailpit, started by `docker compose up -d`) |
| See the traces, metrics and logs | `docker compose --profile observability up -d`, run the server with `OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318`, then open Grafana at <http://localhost:3001> |

Before you call a change done, run fmt, clippy and the tests. CI runs the same commands and rejects any failure. On a pull request, CI runs them only for the packages your change can affect, which `cargo xtask affected` lists ([docs/testing.md](docs/testing.md#what-ci-runs)).

## Where things are

```text
server/                  the binary and composition root
  src/modules.rs         wiring: which adapter implements each port
  src/bridges/           one module's port, answered by another module: modules never depend on each other
  src/app.rs             HTTP router, middleware, health probes
  src/auth.rs            middleware: access token and address -> kernel::Actor for each request
  src/observability.rs   middleware: each request's span, its duration metric and its Sentry scope
  src/jobs.rs            the Worker that runs every module's background jobs, and TracedJobs, the kernel::Jobs that modules queue them with
  src/worker.rs          background delivery of queued notifications
  src/graphql.rs         the GraphQL schema, merged from every module
  schema.graphql         GraphQL schema snapshot (generated, committed)
  tests/api/             end-to-end REST and GraphQL tests (in-memory adapters)
  tests/telemetry.rs     the binary exports over OTLP, configured as a deployment would be
shared/kernel/           AppError and ErrorKind, Actor, the Authorizer, FeatureFlags and Jobs ports, JobHandler, Clock, PageRequest and Page (keyset pagination). No I/O.
shared/platform/         configuration (env vars), telemetry (stdout, OpenTelemetry, Sentry), each module's database (writer, reader, push_page)
                         and cache (the Cache port: memory, Redis), migration runner
shared/web/              problem-details errors, GraphQL error mapping, Json/Path/Query/Bytes extractors, CurrentActor, PageDto, GraphQL connections, the Costly guard
modules/identity/        authentication: credentials, sessions, email links, service accounts and their client secrets, or an identity provider's tokens (OIDC)
modules/access/          authorization: IAM-style policies, roles, groups, who holds them; implements Authorizer
modules/features/        feature flags: who each feature is on for; implements FeatureFlags
modules/notifications/   email outbox and delivery: SMTP, or providers' APIs (SMS and push later)
modules/files/           uploads: records, and contents behind the BlobStore port (directory, S3, memory)
modules/jobs/            background jobs: the JobQueue port (Postgres, SQS, RabbitMQ, memory), DeadJobRepository (Postgres, memory), retries, dead jobs; implements Jobs
modules/users/           example: users (extend it)
modules/orders/          example: private data, ownership, policies with conditions (replace it)
modules/<module>/
  contracts/             what the module offers others: traits and plain data, used only by server's bridges (optional)
  domain/                entities, value objects, domain errors and their codes, ports (traits),
                         authorization.rs (actions, resources, condition keys: MODULE_ACCESS),
                         features.rs (the features it is releasing: FEATURES; optional),
                         jobs.rs (the kinds of background job it runs: JOBS; optional)
  domain/policies/       the module's built-in policies, IAM JSON
  application/           use cases, one file each, bundled in <Module>UseCases
  infrastructure/        port implementations (Postgres, in-memory, others), migrations/, sqlx.toml,
                         tests/contract.rs: the checks every adapter of a port must pass
  api/                   REST routes (rest.rs), GraphQL resolvers (graphql.rs), wire types (dto.rs)
xtask/                   `cargo xtask affected | architecture | migrations | rename`; the rules are in src/architecture.rs and src/migrations.rs, and what CI checks in src/affected.rs
docs/                    architecture, conventions, testing, guides, decision records (ADRs)
docs/product/            the product's documents: status, requirements, plans, risks, test report, operations (register.md lists them)
```

## Rules

The architecture test (`xtask/tests/architecture.rs`, part of `cargo test`), `cargo xtask migrations`, clippy and the schema snapshot enforce these. A failing check says how to fix the problem: fix the code, don't weaken the check. Changing a rule is an architecture decision and needs an ADR.

1. **Dependencies point inward.** Inside a module: `api → application → domain ← infrastructure`, and `application` may use its own `contracts`. The full table is in [docs/architecture.md](docs/architecture.md#the-dependency-rule).
2. **Inner layers stay pure.** `shared/kernel`, `contracts`, `domain` and `application` must not depend on axum, async-graphql, sqlx, tokio, tower or any other I/O crate. If you need I/O, define a trait (a port) in `domain` and implement it in `infrastructure`.
3. **Modules never depend on each other.** No crate of a module depends on a crate of another module, not even in tests: each module builds, tests and can be removed on its own, and only `server` sees them all. When module A needs module B, A declares the port it needs, in its own words, in `a/domain`; B offers what it has, a trait and plain data types, in `modules/b/contracts`; and a bridge in `server/src/bridges/a.rs` implements A's port with B's contract. A bridge translates and delegates, nothing more. The worked example is orders → users: `orders_domain::CustomerDirectory` ← `bridges::orders::UsersCustomerDirectory` → `users_contracts::UserDirectory`. What every module needs is a port in `shared/kernel` instead (`Authorizer`, `FeatureFlags`, `Jobs`), implemented by one module and handed to all by `server`.
4. **Modules own their data.** Each module has its own Postgres schema, which holds its tables and its migration history (`<module>._sqlx_migrations`, configured in `infrastructure/sqlx.toml`). Never query, join or add a foreign key to another module's tables: a module may have a database of its own (`<MODULE>_DATABASE_URL`). Postgres adapters take a `platform::database::Database`: write, and read what must be current, through `writer()`; read only what may lag a moment, such as lists, through `reader()`.
5. **Only `server` picks implementations.** Use cases receive ports as `Arc<dyn Trait>`. Concrete types are chosen in `server`, nowhere else: those that depend on configuration (the blob store, the email sender, the job queue) in `src/main.rs`, the rest in `src/modules.rs`.
6. **One error type.** Ports and use cases return `kernel::AppError`. Each module's domain error enum converts into it, and that `From` impl defines the module's stable error codes (`users.email_taken`). Codes are part of the API: never change or reuse one that has shipped. For unexpected failures use `AppError::internal(source)`: the source is logged and the client only sees "internal error".
7. **Handlers are thin.** REST handlers and GraphQL resolvers parse the input, call one use case and map the result. Business rules live in the domain and the use cases.
8. **Use `web::{Json, Path, Query, Bytes}`**, never axum's own extractors, so bad input gets the standard problem-details response. In resolvers, convert errors with `.map_err(graphql_error)`.
9. **REST and GraphQL stay in step.** Both use the same wire types from `api/src/dto.rs`, camelCase in both. A new use case usually gets a REST route and a GraphQL field. Uploads are the exception: a GraphQL request is JSON, so file contents go over REST only (`POST /api/v1/files`). A field that hashes or checks a password, or sends an email, takes `#[graphql(guard = "Costly")]` from `web`: an HTTP request runs one such field, as a REST request makes one call.
10. **Migrations are append-only, and keep the running release working.** Never edit, rename or delete a migration that has been merged, that is, one that is on `main`, which releases are built from. Until then, a migration may still change in its pull request, or in one stacked on it ([ADR 0027](docs/adr/0027-merged-means-on-the-default-branch.md)); say in the pull request that databases which ran the earlier version need that schema reset. Add a new one named `<UTC timestamp>_<description>.sql` (`date -u +%Y%m%d%H%M%S`). A migration runs while the previous release still serves, so it only adds, takes its locks with a timeout, and leaves removing things to a later release: follow "Change the database schema" below. `cargo xtask migrations` checks this, and CI runs it.
11. **No `unwrap()` outside tests** (clippy enforces this). Use `?`, or `expect("why this cannot fail")` for real invariants.
12. **Every implementation of a port behaves the same.** When you change a port, update every adapter, and add checks to the port's contract (`infrastructure/tests/contract.rs`), which `kernel::contract_tests!` runs against each of them. A bridge is tested next to it, in `server/src/bridges/`, against the module it calls.
13. **Use cases authorize.** A use case that reads or changes data takes `actor: &Actor` as its first argument and asks its `Authorizer` before anything else but a feature check (rule 15): `self.authorizer.authorize(actor, &ACTION.on(resource)).await?`, or `authorize_or_hide(actor, &request, NotFound)` for someone's data, so that callers who may not see it get its 404. Take the acting user from the actor, never from a request field. A caller can be a service account: use `actor.require_user()?` where it must be a person, such as the owner of what it creates, and `actor.principal_id()` to record who acted. Handlers pass `CurrentActor`, resolvers pass `graphql_actor(ctx)`. Actions, resource types and condition keys are declared in the module's `domain/src/authorization.rs` (`MODULE_ACCESS`), and a resource's name is a URN that a function there builds with `kernel::urn` (`urn:bento::orders:order/<id>`; [ADR 0029](docs/adr/0029-urn-resource-names.md)), never by hand. Who may do what is decided by policies, never by code that checks roles. See [docs/architecture.md](docs/architecture.md#security).
14. **Secrets stay secret.** Passwords, tokens and client secrets are stored only as hashes, except in the emails that carry a link: the notifications outbox keeps each email's body until it is sent. They are never logged, and never in a `Debug` output: types that hold one implement `Debug` by hand and redact it. An email's body counts, since it may carry a link with a token in it.
15. **Features are off by default.** Put behaviour behind a feature when it should reach users gradually, or be switched off without a deploy. A feature is a `kernel::Feature` declared in the module's `domain/src/features.rs` and listed in its `FEATURES`. The use case asks for it first, `self.features.require(actor, REORDER).await?`, so that while the feature is off for the caller the use case does not exist (`feature.unavailable`, 404). A feature is off until an admin turns it on, for everyone, a share of users or named users, and off whenever its rollout cannot be read. Nothing in code turns one on. Flags decide what is released, policies who may use it. Once a feature is on for everyone, delete it and its checks, and never reuse its name. See [docs/architecture.md](docs/architecture.md#feature-flags).
16. **Every primary key is made of UUIDs.** A table has `id UUID PRIMARY KEY`, a version 7 UUID: the domain makes it for an entity, as a newtype (`RoleId::generate()`), and the adapter for a row the domain never shows, such as a token. A table that links two others is keyed by the pair of their ids. What callers look a row up by, a name or a hash, is a `NOT NULL UNIQUE` column beside the key, and routes and policies use it ([ADR 0028](docs/adr/0028-uuid-primary-keys.md)). `cargo xtask migrations` checks it.

## Recipes

### Add a use case

1. **Domain**: add the behaviour to the entity. Add any new error variant together with its code in the `From<…Error> for AppError` impl. Add a port method if you need new data. Declare the use case's action in `authorization.rs` (see "Add an action or a policy").
2. **Infrastructure**: implement new port methods in every adapter of the port (`postgres.rs`, `memory.rs`, and for contents also `local.rs` and `s3.rs`). Add a migration if the schema changes.
3. **Application**: add `src/<verb_noun>.rs` with a `VerbNoun` struct, `new(…)` and `async fn execute(&self, actor: &Actor, …) -> Result<_, AppError>` that checks the actor first (rule 13), plus unit tests that use the in-memory adapters and `kernel::testing::FakeAuthorizer`: what the use case asks (`asked()`), and what a caller gets when the answer is no (403, or the 404 of someone's data; 401 when anonymous). Register it in `<Module>UseCases`.
4. **API**: add a handler and route in `rest.rs` (take `CurrentActor`), a field in `graphql.rs` (use `graphql_actor(ctx)`) and wire types in `dto.rs`.
5. **Tests**: end to end in `server/tests/api/`. A new port method gets checks in the port's contract, `infrastructure/tests/contract.rs`, which runs them against every adapter, Postgres included.
6. If the GraphQL schema changed, run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema` and commit `server/schema.graphql`.

Walkthrough with code: [docs/guides/add-a-use-case.md](docs/guides/add-a-use-case.md).

### Change the database schema

A migration runs while the previous release is still serving, and that release must keep working: during the rollout, and after a rollback. The reasons, and the steps for each common change, are in [docs/guides/change-the-database-schema.md](docs/guides/change-the-database-schema.md).

1. **Add a migration**, never edit one that is on `main`: `modules/<module>/infrastructure/migrations/<date -u +%Y%m%d%H%M%S>_<description>.sql`. It changes only its module's schema, and names tables `<module>.<table>`. A new table's key is `id UUID PRIMARY KEY`, or the pair of ids it links (rule 16).
2. **Expand now, contract later.** Add tables, nullable columns, columns with a constant default, indexes, and constraints `NOT VALID`. Dropping, renaming, retyping or `SET NOT NULL` on what the previous release uses is a later pull request's migration. That migration ships only after the release whose code stopped using the old shape runs everywhere. A rename is a new column that the code writes alongside the old one, never `RENAME`.
3. **Lock with a timeout.** A migration that changes an existing table, or adds a foreign key that references one, starts with `SET LOCAL lock_timeout = '5s';`. Never a plain `SET`, and never `0` or a `RESET` before the change. The timeout bounds how long queries wait behind the migration; it does not stop them waiting. The exception is step 4's migration, which holds one concurrent index statement and needs no timeout.
4. **Index concurrently.** On an existing table: `CREATE INDEX CONCURRENTLY`, without `IF NOT EXISTS`, alone in a migration whose very first line is `-- no-transaction`. Such a migration holds exactly one statement.
5. **Validate later.** Add a `CHECK` or foreign key to an existing table `NOT VALID`, and `VALIDATE CONSTRAINT` in a later migration. `NOT VALID` still checks new writes, so the running release must already write only rows that pass: if it does not, ship that code first.
6. **Change many rows from a job**, in batches, never with an `UPDATE` or `DELETE` in a migration.
7. **Run `cargo xtask migrations`**, and fix what it reports. A `-- safe: <reason>` comment above a statement overrides a rule. Write one only with a reason that the person you work for has confirmed, such as which release stopped using a column, and never just to pass the check.
8. **Deploying.** In deployment configuration that you write, run `bento migrate` as its own step before the rollout, and run the instances with `DATABASE_RUN_MIGRATIONS=false`. Never write a down migration, or undo one by hand: roll back the code, and fix the schema forward with a new migration.

### Page a list

A list that grows with use takes a `kernel::PageRequest` and returns a `kernel::Page<T>`, read by keyset: never an offset or page numbers ([ADR 0018](docs/adr/0018-keyset-pagination.md)). The Postgres adapter ends its `QueryBuilder` with `platform::database::push_page`; the in-memory one uses `page.read(items, sort_key)`, with the same `sort_key` function. REST takes `?limit&after&before` and returns `Json(PageDto::new(page))`; GraphQL takes `first`, `after`, `last` and `before` and returns `web::connection(page)`. Copy the list's contract checks from the users module, and index the filter, then the time, then the id. The details are in [docs/conventions.md](docs/conventions.md#lists).

### Add an action or a policy

1. Declare the action in the checking module's `domain/src/authorization.rs` (`pub const EXPORT_ORDERS: Action = Action::new("orders:ExportOrders");`), add it to `MODULE_ACCESS.actions`, and ask for it in the use case. A new kind of resource goes in `resource_types`, with a function that names one with `kernel::urn`; a new fact that policies may test goes in `condition_keys`.
2. To let users do it by default, allow it in a built-in policy: a JSON file in `domain/policies/`, listed in `MODULE_ACCESS.policies` with the roles it is attached to (`attach_to`). Every signed-in user holds `authenticated`, every service account `service`, and callers without a token `anonymous`. The next startup installs the change. Admins hold `AdministratorAccess`, which allows everything.
3. The rest is run-time data. Admins write policies (`PUT /api/v1/policies/{name}`) and create roles and groups (`PUT /api/v1/roles/{role}`, `PUT /api/v1/groups/{group}`). They attach policies to roles, groups, users or service accounts (`PUT /api/v1/roles/{role}/policies/{policy}`, `/api/v1/groups/{group}/policies/{policy}`, `/api/v1/users/{id}/policies/{policy}`, `/api/v1/service-accounts/{id}/policies/{policy}`). They give roles to users, service accounts or groups (`PUT /api/v1/users/{id}/roles/{role}`, `/api/v1/service-accounts/{id}/roles/{role}`, `/api/v1/groups/{group}/roles/{role}`, or `bento grant-role <email> <role>`), and add users and service accounts to groups (`PUT /api/v1/groups/{group}/members/{id}`). Changes apply from the caller's next request.

### Put a feature behind a flag

1. **Declare it** in the module's `domain/src/features.rs`, and add it to `FEATURES`: `pub const EXPORT_ORDERS: Feature = Feature::new("orders:ExportOrders", "What turning it on changes.");`. A module's first feature also needs `pub mod features;` in `domain/src/lib.rs`, and its `FEATURES` in `feature_catalog()` in `server/src/modules.rs`.
2. **Ask in the use case**, never in a handler, resolver or adapter. The use case takes `features: Arc<dyn FeatureFlags>`, which `server` passes to the module's `<Module>UseCases::new`, and starts with `self.features.require(actor, EXPORT_ORDERS).await?`. To change only part of what it does, branch on `self.features.is_on(actor, EXPORT_ORDERS).await`, and leave the code for off as it was.
3. **Test both sides** with `kernel::testing::FakeFeatures`: for a use case gated by `require`, check that `off()` returns `feature.unavailable` before any other work, and that `on(&[EXPORT_ORDERS])` lets the use case proceed. For an `is_on` branch, check that off preserves the use case’s existing behaviour and still does its usual work. End to end, an admin turns the feature on first (`PUT /api/v1/features/orders:ExportOrders`), as in `server/tests/api/features.rs`.
4. **Release it** at run time. An admin sets who it is on for with `PUT /api/v1/features/{name}`: `{"users": ["<id>"]}`, then `{"percent": 10}`, then `{"everyone": true}`; `{}` turns it off. Changes apply from the next request. Clients learn what is on for them from `GET /api/v1/features/enabled`.
5. **Remove it** once it is on for everyone and has proved itself: delete the feature and its checks, and keep the code for on. Its name stays retired.

### Run work in the background

1. **Declare the kind of job** in the module's `domain/src/jobs.rs`, and add it to `JOBS`: `pub const SEND_RECEIPT: JobKind = JobKind::new("orders:SendReceipt");` (10 tries and a 60-second timeout unless `.with_max_attempts(n)` or `.with_timeout(d)` say otherwise). A module's first job also needs `pub mod jobs;` in `domain/src/lib.rs`, and its `JOBS` in `job_catalog()` in `server/src/modules.rs`.
2. **Handle it** in the application layer: a struct that implements `kernel::JobHandler`, reading its payload with `job.payload::<T>()?`. Make it idempotent, since a job can run twice, and return `Internal` only for what may pass: that is tried again, after longer and longer waits, and any other error kills the job at once. List it in `<Module>UseCases::job_handlers()`, which `Modules::wire` adds; the server does not start while a kind has no handler.
3. **Queue it** from a use case, after the change it follows is saved: `self.jobs.enqueue(NewJob::new(SEND_RECEIPT, &payload)?).await?`, with `jobs: Arc<dyn kernel::Jobs>` passed to `<Module>UseCases::new` by `server`. Payloads hold ids and values, never secrets. `.at(when)` runs it later.
4. **Test** the use case with `kernel::testing::FakeJobs` (`enqueued()`), the handler on its own with `kernel::Job::new(…)`, and end to end with `app.run_jobs()`, as `server/tests/api/jobs.rs` does.

Never `tokio::spawn` work from a use case. Jobs wait in Postgres, or in SQS or RabbitMQ (`JOBS_QUEUE`); whichever it is, count on neither order nor a single run. Jobs that die wait for an admin at `/api/v1/jobs/dead`. Walkthrough with code: [docs/guides/run-work-in-the-background.md](docs/guides/run-work-in-the-background.md); design: [ADR 0019](docs/adr/0019-background-jobs.md).

### Add or swap an adapter

1. Implement the port in `modules/<module>/infrastructure/src/<adapter>.rs`, such as an `AzureBlobStore` for `files_domain::BlobStore`, and export it from `lib.rs`.
2. Add it to the port's contract, `infrastructure/tests/contract.rs`: one more line in `kernel::contract_tests!`, with the attributes it needs (`#[ignore = "needs …"]` for an external service) and its constructor. It may replace the others once it passes every check.
3. Choose it in `server`: `src/main.rs` builds the adapters that depend on configuration (`blob_store`, the email sender, the job queue), `src/modules.rs` the rest. Add its settings to `platform::config` and `.env.example`.

### Use an identity provider

Set `AUTH_PROVIDER=oidc`, `AUTH_OIDC_ISSUER` and `AUTH_OIDC_AUDIENCE`, and name the provider's claims if they differ from the defaults. No code changes: [docs/guides/use-an-identity-provider.md](docs/guides/use-an-identity-provider.md) has the settings for Firebase, Auth0, Cognito, Entra ID, Okta and Keycloak. Never link users by email address, and test with `identity_infrastructure::testing::FakeProvider`, as `server/tests/api/provider.rs` does.

### Let another service call the API

The program signs in as a service account ([ADR 0025](docs/adr/0025-service-accounts.md)). An admin creates it (`POST /api/v1/service-accounts`) and its first client secret (`POST /api/v1/service-accounts/{id}/secrets`), and gives it only the roles, groups or policies it needs. The program trades its id and secret for a 15-minute access token at `POST /api/v1/auth/token`, OAuth 2.0's client credentials grant, so any OAuth library works. It rotates its own secrets before they expire. The steps, with the rotation protocol, are in [docs/guides/call-the-api-from-another-service.md](docs/guides/call-the-api-from-another-service.md). Behind an identity provider there are no service accounts, and the provider's machine-to-machine tokens are refused, since they name no user: programs cannot call the API there yet.

### Send email through a provider

Set `MAIL_TRANSPORT` to `mailgun`, `mailchimp`, `sendgrid`, `postmark` or `resend`, with `MAIL_API_KEY` and `MAIL_FROM`. Or keep `smtp` and put the provider's relay in `MAIL_SMTP_URL`. No code changes: [docs/guides/send-email.md](docs/guides/send-email.md) has the settings. Another provider's API is a variant of `EmailApi` and a file in `modules/notifications/infrastructure/src/api/`, tested against `FakeApi`. A refusal fails the email at once, and an outage, a timeout or a rate limit is retried; keep that rule the same for every sender.

### Send telemetry to a backend

Set `OTEL_EXPORTER_OTLP_ENDPOINT`, with the backend's key in `OTEL_EXPORTER_OTLP_HEADERS`, or `SENTRY_DSN` for errors and panics. No code changes: [docs/guides/observability.md](docs/guides/observability.md) has the settings for a collector, Grafana Cloud, Honeycomb, New Relic, Dynatrace, Datadog and Sentry. In code, record with `tracing` in any layer: events, and spans with `#[tracing::instrument(skip_all, fields(…))]`. Metrics use OpenTelemetry's API, in adapters and `server` only, with attributes that take few values. Whatever is recorded reaches every backend, so never record a secret or personal data.

### Cache something

Caching is an adapter's concern: wrap the port in an adapter that takes the module's `Arc<dyn platform::cache::Cache>`, as `orders_infrastructure::CachedCustomerDirectory` does. Cache only what can go stale safely or not at all, and treat a cache error as a miss. Add the wrapper to the port's contract, and give it `resources.module("<module>")?.cache` in `Modules::postgres` and a `MemoryCache` in `Modules::in_memory`. What must not be lost before it expires, such as the identity module's revoked tokens, is not a cache: an adapter runs commands on the module's `cache_server` and treats an error as an error ([ADR 0026](docs/adr/0026-revoke-access-tokens.md)).

### Add a module

Follow [docs/guides/add-a-module.md](docs/guides/add-a-module.md). In short: copy `modules/orders` and rename it, give it its own schema in `sqlx.toml`, register its crates in the root `Cargo.toml`, then wire it into `server/src/modules.rs` (its name and migrations go in `migrations()`, its `MODULE_ACCESS` in `catalog()`, its `FEATURES`, if it has any, in `feature_catalog()`, and its `JOBS` and `job_handlers()`, if it runs jobs, in `job_catalog()` and `wire`), `app.rs` and `graphql.rs`. If it needs another module, give it a port and a bridge (rule 3).

### Add a dependency

Add it to `[workspace.dependencies]` in the root `Cargo.toml` with a full version, then use `name.workspace = true` in the crate. Check that the layer may use it (rule 2).

## Definition of done

- `cargo fmt --all`, clippy with `-D warnings` and `cargo test --workspace` pass. If you touched SQL, the Postgres tests pass too, and so does `cargo xtask migrations`.
- New behaviour has tests at the lowest level that can show it ([docs/testing.md](docs/testing.md)).
- `server/schema.graphql` is regenerated and committed if the GraphQL schema changed.
- Docs are updated when commands, rules, layout or behaviour change, including this file.
- Architectural decisions are recorded in [docs/adr/](docs/adr/).
- A notable change has an entry in the Unreleased section of [CHANGELOG.md](CHANGELOG.md). A fix says what a project made from the template must change to get it, since projects copy the code.
- A change to the release's scope, risks, known issues or evidence updates its document in [docs/product/](docs/product/register.md).
- Commits follow Conventional Commits: `feat(orders): …`, `fix(users): …`.

## Don't

- Add a dependency to an inner layer to make something compile.
- Silence a lint with `#[allow(…)]` without a comment saying why.
- Edit `server/schema.graphql` by hand, or a migration that is on `main`.
- Drop, rename or retype a column or table in the release whose code stops using it, or write `-- safe:` in a migration to quiet the check.
- Put business logic in handlers, resolvers or adapters.
- Commit `.env` or any secret.
- Name a base image by its tag alone, or an action by a tag: pin it by digest or commit, and let Dependabot propose the next one ([ADR 0030](docs/adr/0030-pin-scan-and-sign-the-image.md)). Never lower the image scan's cutoff to pass CI: update the base image or the crate.
- Decide who may do something in a handler or resolver, or trust a user id sent in a request to say who is acting.
- Build `Actor::system()` from anything a request sent.
- Make a long-lived access token, or an API key that skips the token endpoint, for a program. It signs in as a service account, with a client secret that expires and that it rotates. Never give a service account `admin` to make a 403 go away.
- Check a caller's roles in code (`if admin { … }`). Ask the authorizer, and let policies decide.
- Check a feature in a handler, resolver or adapter, or turn one on in code. Use cases ask `FeatureFlags`, and only admins turn features on.
- Use a feature to decide who may do something (that is what policies are for), or reuse the name of a removed feature: its old rollout would come back with it.
- Depend on another module's crate, even in a test. Declare a port in your module, and bridge it in `server/src/bridges/`.
- Call OpenTelemetry, Sentry or another vendor's SDK from a module's inner layers. Record with `tracing`, and let `platform::telemetry` decide where it goes.
- Page a list by offset or page number, or return a list that grows with use whole. Return a `Page`, read by keyset.
- Spawn a task from a use case or a handler for work that must happen. Queue a job: it is retried, survives restarts, and is kept for an admin when it dies.
- Mix unrelated changes in one pull request.
