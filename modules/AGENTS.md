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
4. **API**: add a handler and route in `rest.rs` (take `CurrentActor`), a field in `graphql.rs` (use `graphql_actor(ctx)`) and wire types in `dto.rs`.
5. **Tests**: end to end in `server/tests/api/`. A new port method gets checks in the port's contract, `infrastructure/tests/contract.rs`, which runs them against every adapter, Postgres included.
6. If the GraphQL schema changed, run `UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema` and commit `server/schema.graphql`.

Walkthrough with code: [docs/guides/add-a-use-case.md](../docs/guides/add-a-use-case.md).

## Change the database schema

A migration runs while the previous release is still serving, and that release must keep working: during the rollout, and after a rollback. The reasons, and the steps for each common change, are in [docs/guides/change-the-database-schema.md](../docs/guides/change-the-database-schema.md).

1. **Add a migration**, never edit one that is on `main`: `modules/<module>/infrastructure/migrations/<date -u +%Y%m%d%H%M%S>_<description>.sql`. It changes only its module's schema, and names tables `<module>.<table>`. A new table's key is `id UUID PRIMARY KEY`, or the pair of ids it links (rule 16).
2. **Expand now, contract later.** Add tables, nullable columns, columns with a constant default, indexes, and constraints `NOT VALID`. Dropping, renaming, retyping or `SET NOT NULL` on what the previous release uses is a later pull request's migration. That migration ships only after the release whose code stopped using the old shape runs everywhere. A rename is a new column that the code writes alongside the old one, never `RENAME`.
3. **Lock with a timeout.** A migration that changes an existing table, or adds a foreign key that references one, starts with `SET LOCAL lock_timeout = '5s';`. Never a plain `SET`, and never `0` or a `RESET` before the change. The timeout bounds how long queries wait behind the migration; it does not stop them waiting. The exception is step 4's migration, which holds one concurrent index statement and needs no timeout.
4. **Index concurrently.** On an existing table: `CREATE INDEX CONCURRENTLY`, without `IF NOT EXISTS`, alone in a migration whose very first line is `-- no-transaction`. Such a migration holds exactly one statement.
5. **Validate later.** Add a `CHECK` or foreign key to an existing table `NOT VALID`, and `VALIDATE CONSTRAINT` in a later migration. `NOT VALID` still checks new writes, so the running release must already write only rows that pass: if it does not, ship that code first.
6. **Change many rows from a job**, in batches, never with an `UPDATE` or `DELETE` in a migration.
7. **Run `cargo xtask migrations`**, and fix what it reports. A `-- safe: <reason>` comment above a statement overrides a rule. Write one only with a reason that the person you work for has confirmed, such as which release stopped using a column, and never just to pass the check.
8. **Deploying.** In deployment configuration that you write, run `bento migrate` as its own step before the rollout, and run the instances with `DATABASE_RUN_MIGRATIONS=false`. Never write a down migration, or undo one by hand: roll back the code, and fix the schema forward with a new migration.

## Page a list

A list that grows with use takes a `kernel::PageRequest` and returns a `kernel::Page<T>`, read by keyset, never by offset or page number ([ADR 0018](../docs/adr/0018-keyset-pagination.md)). The Postgres adapter ends its `QueryBuilder` with `platform::database::push_page`; the in-memory one uses `page.read(items, sort_key)`, with the same `sort_key`. REST returns `Json(PageDto::new(page))`, GraphQL `web::connection(page)`. The use case asks about each item on the page with `authorize_each`, so that a list hides what a read hides. Copy the contract checks from the users module, and index the filter, then the time, then the id. The details are in [docs/conventions.md](../docs/conventions.md#lists).

## Add an action or a policy

1. Declare the action in the checking module's `domain/src/authorization.rs` (`pub const EXPORT_ORDERS: Action = Action::new("orders:ExportOrders");`), add it to `MODULE_ACCESS.actions`, and ask for it in the use case. A new kind of resource goes in `resource_types`, with a function that names one with `kernel::urn`; a new fact that policies may test goes in `condition_keys`.
2. To let users do it by default, allow it in a built-in policy: a JSON file in `domain/policies/`, listed in `MODULE_ACCESS.policies` with the roles it is attached to (`attach_to`). Every signed-in user holds `authenticated`, every service account `service`, and callers without a token `anonymous`. The next startup installs the change. Admins hold `AdministratorAccess`, which allows everything.
3. The rest is run-time data. Admins write policies, roles and groups, attach policies to them and to principals, give roles, and fill groups, through the API ([its routes](../docs/architecture.md#http-surface)) or `bento grant-role`. Changes apply from the caller's next request.

## Put a feature behind a flag

1. **Declare it** in the module's `domain/src/features.rs`, and add it to `FEATURES`: `pub const EXPORT_ORDERS: Feature = Feature::new("orders:ExportOrders", "What turning it on changes.");`. A module's first feature also needs `pub mod features;` in `domain/src/lib.rs`, and its `FEATURES` in `feature_catalog()` in `server/src/modules.rs`.
2. **Ask in the use case**, never in a handler, resolver or adapter. The use case takes `features: Arc<dyn FeatureFlags>`, which `server` passes to the module's `<Module>UseCases::new`, and starts with `self.features.require(actor, EXPORT_ORDERS).await?`. To change only part of what it does, branch on `self.features.is_on(actor, EXPORT_ORDERS).await`, and leave the code for off as it was.
3. **Test both sides** with `kernel::testing::FakeFeatures`, `off()` and `on(&[EXPORT_ORDERS])`, as [testing](../docs/testing.md#writing-tests) says. End to end, an admin turns the feature on first (`PUT /api/v1/features/orders:ExportOrders`), as in `server/tests/api/features.rs`.
4. **Release it** at run time. An admin sets who it is on for with `PUT /api/v1/features/{name}`: `{"users": ["<id>"]}`, then `{"percent": 10}`, then `{"everyone": true}`; `{}` turns it off. Changes apply from the next request. Clients learn what is on for them from `GET /api/v1/features/enabled`.
5. **Remove it** once it is on for everyone and has proved itself: delete the feature and its checks, and keep the code for on. Its name stays retired.

## Run work in the background

1. **Declare the kind of job** in the module's `domain/src/jobs.rs`, and add it to `JOBS`: `pub const SEND_RECEIPT: JobKind = JobKind::new("orders:SendReceipt");` (10 tries and a 60-second timeout unless `.with_max_attempts(n)` or `.with_timeout(d)` say otherwise). A module's first job also needs `pub mod jobs;` in `domain/src/lib.rs`, and its `JOBS` in `job_catalog()` in `server/src/modules.rs`.
2. **Handle it** in the application layer: a struct that implements `kernel::JobHandler`, reading its payload with `job.payload::<T>()?`. Make it idempotent, since a job can run twice, and return `Internal` only for what may pass: that is tried again, after longer and longer waits, and any other error kills the job at once. List it in `<Module>UseCases::job_handlers()`, which `Modules::wire` adds; the server does not start while a kind has no handler.
3. **Queue it** from a use case, after the change it follows is saved: `self.jobs.enqueue(NewJob::new(SEND_RECEIPT, &payload)?).await?`, with `jobs: Arc<dyn kernel::Jobs>` passed to `<Module>UseCases::new` by `server`. Payloads hold ids and values, never secrets. `.at(when)` runs it later; `.unique_by(id)`, one at a time.
4. **Test** the use case with `kernel::testing::FakeJobs` (`enqueued()`), the handler on its own with `kernel::Job::new(…)`, and end to end with `app.run_jobs()`, as `server/tests/api/jobs.rs` does.

Never `tokio::spawn` work from a use case. Jobs wait in Postgres, or in SQS or RabbitMQ (`JOBS_QUEUE`); whichever it is, count on neither order nor a single run. Jobs that die wait for an admin at `/api/v1/jobs/dead`. Walkthrough with code: [docs/guides/run-work-in-the-background.md](../docs/guides/run-work-in-the-background.md); design: [ADR 0019](../docs/adr/0019-background-jobs.md).

## Erase a deleted user

A module with users' data has an idempotent `kernel::UserEraser` in `server`'s `erasers` ([guide](../docs/guides/add-a-module.md#6-erase-a-deleted-users-data)).

## Add or swap an adapter

1. Implement the port in `modules/<module>/infrastructure/src/<adapter>.rs`, such as an `AzureBlobStore` for `files_domain::BlobStore`, and export it from `lib.rs`.
2. Add it to the port's contract, `infrastructure/tests/contract.rs`: one more line in `kernel::contract_tests!`, with the attributes it needs (for a service, [its integration's](../docs/testing.md#writing-tests) name and `#[ignore]`) and its constructor. It may replace the others once it passes every check.
3. Choose it in `server`: `src/main.rs` builds the adapters that depend on configuration (`blob_store`, the email sender, the job queue), `src/modules.rs` the rest. Add its settings to `platform::config` and `.env.example`.

## Cache something

Caching is an adapter's concern: wrap the port in an adapter that takes the module's `Arc<dyn platform::cache::Cache>`, as `orders_infrastructure::CachedCustomerDirectory` does. Cache only what can go stale safely or not at all, and treat a cache error as a miss. Add the wrapper to the port's contract, and give it `resources.module("<module>")?.cache` in `Modules::postgres` and a `MemoryCache` in `Modules::in_memory`. What must not be lost before it expires, such as the identity module's revoked tokens, is not a cache: an adapter runs commands on the module's `cache_server` and treats an error as an error ([ADR 0026](../docs/adr/0026-revoke-access-tokens.md)).

## Add a module

Follow [docs/guides/add-a-module.md](../docs/guides/add-a-module.md). In short: copy `modules/orders` and rename it, give it its own schema in `sqlx.toml`, register its crates in the root `Cargo.toml`, then wire it into `server/src/modules.rs` (its name and migrations go in `migrations()`, its `MODULE_ACCESS` in `catalog()`, its `FEATURES`, if it has any, in `feature_catalog()`, and its `JOBS` and `job_handlers()`, if it runs jobs, in `job_catalog()` and `wire`), `app.rs` and `graphql.rs`. If it needs another module, give it a port and a bridge (rule 3).

## Record what happens

Record with `tracing`, in any layer: events, and spans with `#[tracing::instrument(skip_all, fields(…))]`. Metrics use OpenTelemetry's API, in adapters and `server` only, with attributes that take few values. Whatever is recorded reaches every backend, so never record a secret or personal data ([observability](../docs/guides/observability.md)).
