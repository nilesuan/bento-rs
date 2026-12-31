# Modules

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose [rules](../AGENTS.md#rules) apply here too: "rule 13" below is one of them. A module that has rules of its own has an `AGENTS.md` too, which [the root's list](../AGENTS.md#where-things-are) names.

Copy from the example, [`orders`](orders/): private data, ownership, and policies with conditions.

## A module's layers

```text
modules/<module>/
  contracts/             what the module offers others: traits and plain data, used only by bridges (optional)
  domain/                entities, value objects, domain errors and their codes, ports (traits),
                         authorization.rs (actions, resources, condition keys: MODULE_ACCESS),
                         features.rs (its feature flags: FEATURES; optional),
                         jobs.rs (the kinds of background job it runs: JOBS; optional)
  domain/policies/       the module's built-in policies, IAM JSON
  application/           use cases, one file each, bundled in <Module>UseCases
  infrastructure/        port implementations (Postgres, in-memory, others), migrations/, sqlx.toml,
                         tests/contract.rs: the checks every adapter of a port must pass
  api/                   REST routes (rest.rs), GraphQL resolvers (graphql.rs), wire types (dto.rs)
```

## Add a use case

First settle, in the issue, what [docs/decide-first.md](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/decide-first.md) asks. `cargo xtask new-use-case <module> <GetThing>` writes one that acts on one thing. For the rest:

1. **Domain**: add the behaviour to the entity. Add any new error variant together with its code in the `From<…Error> for AppError` impl. Add a port method if you need new data. Declare the use case's action in `authorization.rs` (see "Add an action or a policy").
2. **Infrastructure**: implement new port methods in every adapter of the port (rule 12). Add a migration if the schema changes.
3. **Application**: add `src/<verb_noun>.rs` with a `VerbNoun` struct, `new(…)` and `async fn execute(&self, actor: &Actor, …) -> Result<_, AppError>` that checks the actor first (rule 13), plus unit tests that use the in-memory adapters and `kernel::testing::FakeAuthorizer`: what the use case asks (`asked()`), and what a caller gets when the answer is no (403, or the 404 of someone's data; 401 when anonymous). Register it in `<Module>UseCases`.
4. **API**: add a handler in `rest.rs` (take `CurrentActor`, or, where the body may be large, `CurrentUser` before `Blocks`, so that a caller who is not a user is refused before it is read ([ADR 0097](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0097-refuse-an-upload-with-no-user-before-reading-its-body.md)); `#[utoipa::path]`, `routes!`), a field in `graphql.rs` (use `graphql_actor(ctx)`) and wire types in `dto.rs` (`ToSchema`).
5. **Tests**: end to end in `server/tests/api/`, with a row in its `refusals.rs` for each action that the new route and field ask for. A new port method gets checks in the port's contract (rule 12).
6. If the API changed, update the GraphQL and OpenAPI snapshots, and commit them.

Walkthrough with code: [the guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/add-a-use-case.md).

## Change the database schema

A migration runs while the previous release is still serving, and that release must keep working: during the rollout, and after a rollback. The reasons, the steps for each common change, and how to release them are in [the guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/change-the-database-schema.md).

1. **Add a migration**, never edit one that is on `main`: `cargo xtask new-migration <module> <description>` starts the file, in `modules/<module>/infrastructure/migrations/`. It changes its module's schema only (`<module>.<table>`), with keys made of UUIDs (rule 16).
2. **Expand now, contract later.** Add tables, nullable columns, columns with a constant default, indexes, and constraints `NOT VALID`. Drop, rename, retype or `SET NOT NULL` what the previous release uses only in a later release, once the one that stopped using it runs everywhere. A rename is a new column that the code writes alongside the old one, never `RENAME`.
3. **Lock with a timeout.** A migration that changes an existing table, or adds a foreign key that references one, starts with `SET LOCAL lock_timeout = '5s';`: never a plain `SET`, and never `0` or a `RESET` before the change. It changes one existing table. Step 4's migration needs none.
4. **Index concurrently.** On an existing table: `CREATE INDEX CONCURRENTLY`, without `IF NOT EXISTS`, the one statement of a migration whose very first line is `-- no-transaction`.
5. **Validate later.** Add a `CHECK` or foreign key to an existing table `NOT VALID`, and `VALIDATE CONSTRAINT` in a later migration. `NOT VALID` still checks new writes, so the running release must already write only rows that pass.
6. **Change many rows from a job**, in batches, never with an `UPDATE` or `DELETE` in a migration.
7. **Run `cargo xtask migrations`**, and fix what it reports. Write a `-- safe: <reason>` or a `-- safe to wait: <reason>` comment, which overrides a rule, only with a reason that the person you work for has confirmed, never just to pass the check.
8. **Deploying.** In deployment configuration that you write, migrate in a step of its own before the rollout, and run instances with `DATABASE_RUN_MIGRATIONS=false` ([how](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/change-the-database-schema.md#releasing)). Never write a down migration, or undo one by hand: roll back the code, and fix forward.

## Page a list

A list that grows with use takes a `kernel::PageRequest` and returns a `kernel::Page<T>`, read by keyset, never by offset or page number ([ADR 0018](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0018-keyset-pagination.md)). The use case asks about each item on the page with `authorize_each`, so that a list hides what a read hides. How each layer pages, and what to index, is in [docs/conventions.md](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/conventions.md#lists); the contract checks to copy, in [testing](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/testing.md#writing-tests).

## Add an action or a policy

1. Declare the action in the checking module's `domain/src/authorization.rs` (`pub const EXPORT_ORDERS: Action = Action::new("orders:ExportOrders");`), add it to `MODULE_ACCESS.actions`, ask for it in the use case, and add its row to `server/tests/api/refusals.rs`: CI fails without one. A new kind of resource goes in `resource_types`, with a function that names one with `kernel::urn`; a new fact that policies may test goes in `condition_keys`.
2. To let users do it by default, allow it in a built-in policy: a JSON file in `domain/policies/`, listed in `MODULE_ACCESS.policies` with the roles it is attached to (`attach_to`), whose `revision` goes up by one. Every signed-in user holds `authenticated`, every service account `service`, and callers without a token `anonymous`. The next startup installs the change. Admins hold `AdministratorAccess`, which allows everything.
3. The rest is run-time data: admins write policies, roles and groups, and say who holds them, through the API ([its routes](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#http-surface)). Changes apply from the caller's next request.

## Put a feature behind a flag

1. **Declare it** in the module's `domain/src/features.rs`, and add it to `FEATURES`: `pub const EXPORT_ORDERS: Feature = Feature::new("orders:ExportOrders", "What turning it on changes.");`. A module's first also needs `pub mod features;` in `domain/src/lib.rs`, and `.features(…)` in the `Manifest` of its file in `server/src/`. An optional part's is `.lasting()`, one for the server's own work `.all_or_nothing()`.
2. **Ask in the use case**, never in a handler, resolver or adapter. The use case takes `features: Arc<dyn FeatureFlags>`, which is `host.features` in that file, and starts with `self.features.require(actor, EXPORT_ORDERS).await?`, or, before anyone has signed in, `require_for_anyone`. To change only part of what it does, branch on `is_on(actor, EXPORT_ORDERS)`, and leave the code for off as it was. Queued work asks `may_be_on`, and `still_on` at its turn.
3. **Test both sides** with `kernel::testing::FakeFeatures`, and end to end, where an admin turns it on first ([testing](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/testing.md#writing-tests)).
4. **Release it** at run time: an admin turns it on for a few users, a share of them all, then everyone ([rollouts](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#rollouts)).
5. **Remove it**, unless it is lasting, once it has proved itself for everyone: delete it and its checks, and keep the code for on.

## Run work in the background

Never `tokio::spawn` work from a use case: queue a job, once the change it follows is saved. Its kind is declared in the module's `domain/src/jobs.rs`, in `JOBS`, and its handler, a `kernel::JobHandler` in the application layer, is listed in `<Module>UseCases::job_handlers()`: the module's file in `server/src/` gives both, with `Manifest::jobs` and `Parts::job_handlers`. A handler is idempotent, since a job can run twice, and returns `Internal` only for what may pass, and `AppError::too_many_requests` to run later with no try counted: any other error kills the job at once. A payload holds ids and values, never secrets. Whatever the queue, count on neither order nor a single run. The steps, with code and tests: [the guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/run-work-in-the-background.md).

## Erase a deleted user

A module with users' data gives `server` an idempotent `kernel::UserEraser`, with `Parts::user_eraser` ([guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/add-a-module.md#6-erase-a-deleted-users-data)).

## Add or swap an adapter

1. Implement the port in `infrastructure/src/<adapter>.rs`, and export it from `lib.rs` ([those that swap today](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/architecture.md#swapping-an-adapter)).
2. Add it to the port's contract (rule 12): one more line in `kernel::contract_tests!`, with the attributes it needs (for a service, [its integration's](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/testing.md#writing-tests) name and `#[ignore]`) and its constructor. It may replace the others once it passes every check.
3. Choose it in the module's file in `server/src/`, and read its settings there, with `host.settings("ORDERS")`. Bento's own modules get theirs in `framework` (rule 5), with their settings in `platform::config`. Add the settings to `.env.example`.
4. Keep nothing in a Postgres session: a pooler shares it ([ADR 0113](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/adr/0113-size-each-database-pool-and-run-behind-a-pooler.md)).

## Cache something

Follow [the guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/cache-what-a-module-reads.md): wrap the port in an adapter, and add that to the port's contract. A cache error is a miss. Cache only what can go stale safely or not at all: never a decision, a changing fact that a policy may test, a rollout, or what is read to be changed. What must not be lost before it expires, such as the identity module's revoked tokens, is not a cache: it runs on the module's `cache_server`, and an error is an error.

## Add a module

`cargo xtask new-module <module>` writes one, tested, and the file that plugs it into `server`. Make it yours as [the guide](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/add-a-module.md) says. If it needs another module, give it a port and a bridge (rule 3).

## Record what happens

Record with `tracing`, in any layer: events, and spans with `#[tracing::instrument(name = "…", skip_all, fields(…))]`. Never call a vendor's SDK, such as Sentry's: `platform::telemetry` decides where it goes. Metrics use OpenTelemetry's API, in adapters, `framework` and `server` only, with attributes of few values. Never record a secret or personal data. Span and metric names are promised: [list new ones](https://github.com/nilesuan/bento-rs/blob/v0.5.0/docs/guides/observability.md#record-your-own).
