# Modules

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose [rules](../AGENTS.md#rules) apply here too: "rule 13" below is one of them. The [identity](identity/AGENTS.md), [access](access/AGENTS.md) and [notifications](notifications/AGENTS.md) modules add rules of their own.

`users` and `orders` are the examples that show every pattern: copy from them. `orders` shows private data, ownership, and policies with conditions.

## A module's layers

```text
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
```

## Add a use case

1. **Domain**: add the behaviour to the entity. Add any new error variant together with its code in the `From<…Error> for AppError` impl. Add a port method if you need new data. Declare the use case's action in `authorization.rs` (see "Add an action or a policy").
2. **Infrastructure**: implement new port methods in every adapter of the port (`postgres.rs`, `memory.rs`, and for contents also `local.rs` and `s3.rs`). Add a migration if the schema changes.
3. **Application**: add `src/<verb_noun>.rs` with a `VerbNoun` struct, `new(…)` and `async fn execute(&self, actor: &Actor, …) -> Result<_, AppError>` that checks the actor first (rule 13), plus unit tests that use the in-memory adapters and `kernel::testing::FakeAuthorizer`: what the use case asks (`asked()`), and what a caller gets when the answer is no (403, or the 404 of someone's data; 401 when anonymous). Register it in `<Module>UseCases`.
4. **API**: add a handler in `rest.rs` (take `CurrentActor`, or `CurrentUser` before the `Bytes` body extractor for a handler that reads a large body, so a caller who is not a user is refused before the body is read, as the file upload handler does ([ADR 0097](../docs/adr/0097-refuse-an-upload-with-no-user-before-reading-its-body.md)); `#[utoipa::path]`, `routes!`), a field in `graphql.rs` (use `graphql_actor(ctx)`) and wire types in `dto.rs` (`ToSchema`).
5. **Tests**: end to end in `server/tests/api/`, with a row in its `refusals.rs` for each action that the new route and field ask for. A new port method gets checks in the port's contract, `infrastructure/tests/contract.rs`, which runs them against every adapter, Postgres included.
6. If the API changed, run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- schema openapi` and commit what it rewrites.

Walkthrough with code: [docs/guides/add-a-use-case.md](../docs/guides/add-a-use-case.md).

## Change the database schema

A migration runs while the previous release is still serving, and that release must keep working: during the rollout, and after a rollback. The reasons, the steps for each common change, and how to release them are in [docs/guides/change-the-database-schema.md](../docs/guides/change-the-database-schema.md).

1. **Add a migration**, never edit one that is on `main`: `cargo xtask new-migration <module> <description>` starts the file, in `modules/<module>/infrastructure/migrations/`. It changes its module's schema only (`<module>.<table>`), with keys made of UUIDs (rule 16).
2. **Expand now, contract later.** Add tables, nullable columns, columns with a constant default, indexes, and constraints `NOT VALID`. Drop, rename, retype or `SET NOT NULL` what the previous release uses only in a later release, once the one that stopped using it runs everywhere. A rename is a new column that the code writes alongside the old one, never `RENAME`.
3. **Lock with a timeout.** A migration that changes an existing table, or adds a foreign key that references one, starts with `SET LOCAL lock_timeout = '5s';`: never a plain `SET`, and never `0` or a `RESET` before the change. It changes one existing table. Step 4's migration needs none.
4. **Index concurrently.** On an existing table: `CREATE INDEX CONCURRENTLY`, without `IF NOT EXISTS`, the one statement of a migration whose very first line is `-- no-transaction`.
5. **Validate later.** Add a `CHECK` or foreign key to an existing table `NOT VALID`, and `VALIDATE CONSTRAINT` in a later migration. `NOT VALID` still checks new writes, so the running release must already write only rows that pass.
6. **Change many rows from a job**, in batches, never with an `UPDATE` or `DELETE` in a migration.
7. **Run `cargo xtask migrations`**, and fix what it reports. Write a `-- safe: <reason>` or a `-- safe to wait: <reason>` comment, which overrides a rule, only with a reason that the person you work for has confirmed, never just to pass the check.
8. **Deploying.** In deployment configuration that you write, run `bento migrate` as its own step before the rollout, and instances with `DATABASE_RUN_MIGRATIONS=false`. Never write a down migration, or undo one by hand: roll back the code, and fix forward.

## Page a list

A list that grows with use takes a `kernel::PageRequest` and returns a `kernel::Page<T>`, read by keyset, never by offset or page number ([ADR 0018](../docs/adr/0018-keyset-pagination.md)). The use case asks about each item on the page with `authorize_each`, so that a list hides what a read hides. How each layer pages, and what to index, is in [docs/conventions.md](../docs/conventions.md#lists); the contract checks to copy, in [testing](../docs/testing.md#writing-tests).

## Add an action or a policy

1. Declare the action in the checking module's `domain/src/authorization.rs` (`pub const EXPORT_ORDERS: Action = Action::new("orders:ExportOrders");`), add it to `MODULE_ACCESS.actions`, ask for it in the use case, and add its row to `server/tests/api/refusals.rs`: CI fails without one. A new kind of resource goes in `resource_types`, with a function that names one with `kernel::urn`; a new fact that policies may test goes in `condition_keys`.
2. To let users do it by default, allow it in a built-in policy: a JSON file in `domain/policies/`, listed in `MODULE_ACCESS.policies` with the roles it is attached to (`attach_to`). Every signed-in user holds `authenticated`, every service account `service`, and callers without a token `anonymous`. The next startup installs the change. Admins hold `AdministratorAccess`, which allows everything.
3. The rest is run-time data. Admins write policies, roles and groups, attach policies to them and to principals, give roles, and fill groups, through the API ([its routes](../docs/architecture.md#http-surface)) or `bento grant-role`. Changes apply from the caller's next request.

## Put a feature behind a flag

1. **Declare it** in the module's `domain/src/features.rs`, and add it to `FEATURES`: `pub const EXPORT_ORDERS: Feature = Feature::new("orders:ExportOrders", "What turning it on changes.");`. A module's first feature also needs `pub mod features;` in `domain/src/lib.rs`, and its `FEATURES` in `feature_catalog()` in `server/src/modules.rs`.
2. **Ask in the use case**, never in a handler, resolver or adapter. The use case takes `features: Arc<dyn FeatureFlags>`, which `server` passes to the module's `<Module>UseCases::new`, and starts with `self.features.require(actor, EXPORT_ORDERS).await?`. To change only part of what it does, branch on `self.features.is_on(actor, EXPORT_ORDERS).await`, and leave the code for off as it was.
3. **Test both sides** with `kernel::testing::FakeFeatures`, `off()` and `on(&[EXPORT_ORDERS])`, as [testing](../docs/testing.md#writing-tests) says. End to end, an admin turns the feature on first (`PUT /api/v1/features/orders:ExportOrders`), as in `server/tests/api/features.rs`.
4. **Release it** at run time. An admin sets who it is on for with `PUT /api/v1/features/{name}`: `{"users": ["<id>"]}`, then `{"percent": 10}`, then `{"everyone": true}`; `{}` turns it off. Changes apply from the next request. Clients learn what is on for them from `GET /api/v1/features/enabled`.
5. **Remove it** once it is on for everyone and has proved itself: delete the feature and its checks, and keep the code for on. Its name stays retired.

## Run work in the background

Never `tokio::spawn` work from a use case: queue a job, once the change it follows is saved. Its kind is declared in the module's `domain/src/jobs.rs`, in `JOBS`, and its handler, a `kernel::JobHandler` in the application layer, is listed in `<Module>UseCases::job_handlers()`. A handler is idempotent, since a job can run twice, and returns `Internal` only for what may pass: any other error kills the job at once. A payload holds ids and values, never secrets. Whatever the queue, count on neither order nor a single run. The steps, with code and tests: [docs/guides/run-work-in-the-background.md](../docs/guides/run-work-in-the-background.md).

## Erase a deleted user

A module with users' data has an idempotent `kernel::UserEraser` in `server`'s `erasers` ([guide](../docs/guides/add-a-module.md#6-erase-a-deleted-users-data)).

## Add or swap an adapter

1. Implement the port in `modules/<module>/infrastructure/src/<adapter>.rs`, such as an `AzureBlobStore` for `files_domain::BlobStore`, and export it from `lib.rs`.
2. Add it to the port's contract, `infrastructure/tests/contract.rs`: one more line in `kernel::contract_tests!`, with the attributes it needs (for a service, [its integration's](../docs/testing.md#writing-tests) name and `#[ignore]`) and its constructor. It may replace the others once it passes every check.
3. Choose it in `server`: `src/main.rs` builds the adapters that depend on configuration (`blob_store`, the email sender, the job queue), `src/modules.rs` the rest. Add its settings to `platform::config` and `.env.example`.
4. Keep nothing in a Postgres session: a pooler may give each transaction another one (ADR 0113).

## Cache something

Caching is an adapter's concern: wrap the port in one, as `orders_infrastructure::CachedCustomerDirectory` does, and add it to the port's contract. Cache only what can go stale safely or not at all, and treat a cache error as a miss. What must not be lost before it expires, such as the identity module's revoked tokens, is not a cache: it runs on the module's `cache_server`, and an error is an error. How each is wired: [caches](../docs/architecture.md#databases-and-caches-per-module).

## Add a module

Follow [docs/guides/add-a-module.md](../docs/guides/add-a-module.md): copy `modules/orders`, give it a schema of its own, register its crates, and wire it into `server`, as [its step 4](../docs/guides/add-a-module.md#4-wire-it-into-the-server) lists. If it needs another module, give it a port and a bridge (rule 3).

## Record what happens

Record with `tracing`, in any layer: events, and spans with `#[tracing::instrument(skip_all, fields(…))]`. Metrics use OpenTelemetry's API, in adapters and `server` only, with attributes that take few values. Whatever is recorded reaches every backend, so never record a secret or personal data ([observability](../docs/guides/observability.md)).
