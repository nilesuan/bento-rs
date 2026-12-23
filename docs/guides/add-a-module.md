# Add a module

A module is one business capability together with its data: `users`, `orders`, `billing`. This guide creates a `billing` module by copying `orders`, the example that has every layer except a contracts crate.

## 1. Copy the example

```sh
cp -R modules/orders modules/billing
```

In the copied `Cargo.toml` files, rename each package (`orders-domain` → `billing-domain`, and so on) and each internal dependency (`orders-domain.workspace = true` → `billing-domain.workspace = true`). In the Rust code, rename the crate paths (`orders_domain` → `billing_domain`), the types, routes and GraphQL names, the `path` and `tag` of each `#[utoipa::path]` in `api/src/rest.rs`, and what `domain/src/authorization.rs` declares: the module name in `MODULE_ACCESS`, the actions (`orders:GetOrder` → `billing:GetInvoice`), the resource type (`order` → `invoice`), the condition keys, and the built-in policies in `domain/policies/` (`OrdersSelfService` → `BillingSelfService`). Then replace the example's behaviour with yours.

The copy brings `orders:Reorder` and the use case behind it. If billing has no feature to release:

- Delete `domain/src/features.rs` and remove `pub mod features;` from `domain/src/lib.rs`.
- Delete `application/src/reorder.rs`. In `application/src/lib.rs`, remove `mod reorder;`, the `Reorder` re-export, its field and initializer in the use case bundle, and the unused `FeatureFlags` import and constructor parameter.
- Remove the reorder route and handler in `api/src/rest.rs` and the reorder mutation in `api/src/graphql.rs`, including their documentation.

If billing keeps a feature, rename it to `billing:<Feature>` and keep the corresponding declarations, bundle entry, and API operations, renaming their references consistently.

Keep the example's pattern for callers: every use case takes `actor: &Actor` first and asks its `Authorizer` (`authorize`, or `authorize_or_hide` for someone's data); handlers pass `CurrentActor` and resolvers `graphql_actor(ctx)`. See [Security](../architecture.md#security).

Names must not clash with other modules:

- REST paths: give the module its own prefix, `/api/v1/invoices`.
- GraphQL: type names (`#[graphql(name = "...")]`) and query and mutation field names must be unique across all modules.
- Access: the module name in `MODULE_ACCESS` is the prefix of its actions and resources (`billing:`), and policy names must be unique across modules.

Orders needs the users module for its customers, and the copy brings its side of that: the `CustomerDirectory` port and `CachedCustomerDirectory`. Keep them, renamed, only if billing needs users too, with a bridge for it in the server (step 4). Otherwise delete them. Never add another module's crate to billing's `Cargo.toml`: the architecture test refuses it, even as a dev-dependency.

The copy also brings what erases a deleted customer's orders: `EraseCustomerOrders`, in `application/src/erase_customer.rs`, and `OrderRepository::delete_by_customer`. Keep them, renamed, if billing keeps anything about users, and adapt them in step 6.

And it brings the record of what someone does to another user's data ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)): `CancelOrder` records a cancel of someone else's order, `OrderRepository::update` saves the record in `orders.changes`, and `OrdersUseCases::change_records`, with `application/src/change_records.rs`, gives what the `ChangeLog` port reads to the one list of changes. Keep them, renamed, for what billing lets someone do to another user's data, with a migration of billing's own that makes `billing.changes` as orders' `create_changes.sql` does (step 3), and add billing's records to the one list in step 4. Otherwise delete them, with their checks in the tests.

## 2. Register the crates

In the root `Cargo.toml`, add each crate to the `members` list and to `[workspace.dependencies]`:

```toml
[workspace]
members = [
    # ...
    "modules/billing/domain",
    "modules/billing/application",
    "modules/billing/infrastructure",
    "modules/billing/api",
]

[workspace.dependencies]
billing-domain = { path = "modules/billing/domain" }
billing-application = { path = "modules/billing/application" }
billing-infrastructure = { path = "modules/billing/infrastructure" }
billing-api = { path = "modules/billing/api" }
```

## 3. Own the data

`modules/billing/infrastructure/sqlx.toml` gives the module its own schema and migration history:

```toml
[migrate]
create-schemas = ["billing"]
table-name = "billing._sqlx_migrations"
```

Keep the copied `build.rs`. `sqlx::migrate!` embeds the migrations, and the settings in `sqlx.toml`, as the crate compiles, and the script has Cargo compile it again when a migration is added or `sqlx.toml` changes. Without it, an incremental build can leave a new migration out of the binary, without a word. `cargo xtask architecture` checks that every module with migrations has it ([ADR 0055](../adr/0055-a-build-script-watches-the-migrations.md)).

Delete the copied migrations and write the first one with a fresh timestamp:

```sh
touch "modules/billing/infrastructure/migrations/$(date -u +%Y%m%d%H%M%S)_create_invoices.sql"
```

Every table goes in the module's schema, and its primary key is made of UUIDs (`CREATE TABLE billing.invoices (id UUID PRIMARY KEY, ...)`; [ADR 0028](../adr/0028-uuid-primary-keys.md)). `cargo xtask migrations` checks both. Point the SQL in `postgres.rs` at those tables.

## 4. Wire it into the server

- `server/Cargo.toml`: depend on `billing-domain`, `billing-application`, `billing-infrastructure` and `billing-api`.
- `server/src/modules.rs`:
  - if billing needs another module, implement billing's port in a bridge, `server/src/bridges/billing.rs` (with `pub mod billing;` in `server/src/bridges.rs`), using that module's contract, as `bridges/orders.rs` does for orders, and give it to `BillingUseCases::new`;
  - add the module's repository to `Adapters` (`invoices: Arc<dyn InvoiceRepository>`), and create it in `Modules::postgres` on the module's database (`PgInvoiceRepository::new(database("billing")?)`) and in `Modules::in_memory` (`InMemoryInvoiceRepository::default()`);
  - build `BillingUseCases::new(authorizer.clone(), ...)` in `wire`, and return it in a new `pub billing: BillingUseCases` field of `Modules`;
  - add `billing_domain::authorization::MODULE_ACCESS` to `catalog()`, so that policies may name billing's actions and the module's built-in policies are installed;
  - if billing releases features, add `billing_domain::features::FEATURES` to `feature_catalog()`, and pass the flags to `BillingUseCases::new` as orders gets them;
  - if billing runs background jobs, add `billing_domain::jobs::JOBS` to `job_catalog()`, pass `queue` (the `kernel::Jobs`) to `BillingUseCases::new`, and add `billing.job_handlers()` to `job_handlers`, as files does ([guide](run-work-in-the-background.md));
  - if billing keeps anything about users, add `("billing", billing.user_eraser())` to `erasers`, after identity's (step 6);
  - if admins act on billing, it records each such action in a `billing.changes` table, as features does ([ADR 0049](../adr/0049-record-every-admin-action.md)): add `("billing", billing.change_records())` to `changes`, so that admins read them in the one list of changes ([ADR 0047](../adr/0047-one-list-of-every-modules-changes.md)), and add billing's records to `server/tests/api/changes.rs`;
  - add `("billing", &billing_infrastructure::MIGRATOR)` to `migrations()` and update the array length. The name gives the module its database and cache, and its own settings: `BILLING_DATABASE_URL`, `BILLING_CACHE_URL`.
- `server/src/openapi.rs`: `.merge(billing_api::router(modules.billing.clone()))` in `rest`, which gives `App::router` billing's routes and `openapi()` their part of the [OpenAPI document](../adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md).
- `server/src/graphql.rs`: add `BillingQuery` to `Query(...)` and `BillingMutation` to `Mutation(...)`, both in the struct definitions and in `build_schema`.

## 5. Decide who may use it

Admins may do everything already, through `AdministratorAccess`. Everyone else may do only what a policy allows. The built-in policies in `domain/policies/` are what users get by default: in `MODULE_ACCESS`, attach a self-service policy to `authenticated` (every signed-in user) and a read-only one to `support`, as orders does, or to no role. Service accounts hold `service`, not `authenticated`, so they get none of it until an admin gives them a role, a group or a policy. For example, `domain/policies/BillingSelfService.json`:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "YourOwnInvoices",
      "Effect": "Allow",
      "Action": ["billing:GetInvoice", "billing:ListInvoices"],
      "Resource": "urn:bento::billing:invoice/*",
      "Condition": {
        "StringEquals": { "billing:CustomerId": "${principal:Id}" }
      }
    }
  ]
}
```

The next startup installs them, and the access module refuses any that names an action, resource type or condition key that `MODULE_ACCESS` does not declare. Admins can write more policies at run time (`PUT /api/v1/policies/{name}`).

## 6. Erase a deleted user's data

When an admin deletes a user (`DELETE /api/v1/users/{id}`), a `users:EraseUserData` job asks every module to erase what it holds about them, through its `kernel::UserEraser` ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)). A module that keeps a user's id or address, as an owner, a customer, an author or a recipient, must have one, or a deleted user's data stays in it.

- **Find all of it.** Every table that holds a user's id or address, and what it points to outside the database, such as a file's content. A row that must be kept, such as an invoice the law says to keep, keeps what it must and loses what names the person; say so in the project's privacy notice.
- **Add a port method** that deletes it by user, in every adapter, with a check in the port's contract (`infrastructure/tests/contract.rs`): it deletes all of the user's rows, leaves everyone else's, and changes nothing the second time. Deleting many rows, or what is outside the database, goes in batches, or through a job of the module's own, as `files` queues `files:DeleteContent` for each content.
- **Implement `UserEraser`** in the application layer, as orders does:

  ```rust
  #[async_trait]
  impl UserEraser for EraseCustomerInvoices {
      async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
          self.invoices
              .delete_by_customer(CustomerId::from_uuid(user.id))
              .await?;
          Ok(())
      }
  }
  ```

  It runs as the system, with no actor and no authorizer: the users module authorized the deletion. It must be idempotent, since the job runs every eraser at least twice: at once, and again once the requests and jobs that were running have ended, for what they wrote meanwhile; and again when any fails. It must not need another module's data, which may be gone already: `user.id`, `user.email` and `user.until` are all it needs; `user.deleted_by`, who deleted the user, is for the users module's record of the deletion ([ADR 0052](../adr/0052-record-an-account-the-erasure-job-deletes-as-the-admins-deletion.md)). Find data by id where you can: someone may sign up again with the address before the job has run, so what you find by the address alone, erase only up to `until`, as the notifications module does with emails that are about no account. It has an equal share of half of each try, as every module's eraser does: 30 seconds divided by the number of erasers in `erasers`, 5 seconds with the template's six, about 4.3 once billing's is the seventh. Much to erase goes through a job of the module's own, queued first, so that a step cut short still leaves the rest to it, as `files` does past 100 files. Return `Internal` only for what may pass; the job is tried again, up to 20 times, then waits for an admin at `/api/v1/jobs/dead`. A job of the module's that writes about a user, and may run after the erasure has ended, checks that the user still exists.
- **Offer it** from `BillingUseCases::user_eraser()`, and add it to `erasers` in `server/src/modules.rs` (step 4). Test it with the in-memory adapters, and check end to end, in `server/tests/api/erasure.rs`, that nothing of a deleted user is left.

## 7. Expose a contract (optional)

If another module will need billing, add `modules/billing/contracts` (start from `modules/users/contracts`): a trait plus plain data types, never domain types. Contract methods take no actor: the calling module has already checked its caller. Implement the trait in `billing-application`, the way `UserDirectoryService` does, and register the crate as in step 2. Only `server` uses it: the consuming module defines its own port, and a bridge in `server/src/bridges/` implements that port with billing's contract. See [Talking to another module](../architecture.md#talking-to-another-module).

## 8. Test and check

Add end-to-end tests for the new routes, for example `server/tests/api/billing.rs` registered in `server/tests/api/main.rs`. Sign users up with `app.sign_up(...)`, call the routes with `get_as` and `post_as`, and cover each kind of caller: the owner, someone a policy allows (`app.user_with_role(...)`), another user, and an anonymous caller. In `server/tests/api/refusals.rs`, give each route and field its rows, one for each action that it asks for, make in `World::new` what they name, and add to `STATE` the lists that show what they change ([testing](../testing.md#writing-tests)). In `server/tests/api/openapi.rs`, raise `PATHS`, `OPERATIONS` and `LISTS` by the paths, operations and paged lists that billing adds. Then:

```sh
cargo xtask architecture                                  # layer rules, migration names, sqlx.toml, build.rs
cargo xtask migrations                                    # the new migrations keep a running release working
UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema # accept the new GraphQL fields
UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi # accept the new REST routes
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
docker compose up -d
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test --workspace -- --include-ignored
```
