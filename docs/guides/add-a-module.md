# Add a module

A module is one business capability together with its data: `users`, `orders`, `billing`. This guide creates a `billing` module by copying `orders`, the example that has every layer except a contracts crate.

## 1. Copy the example

```sh
cp -R modules/orders modules/billing
```

In the copied `Cargo.toml` files, rename each package (`orders-domain` → `billing-domain`, and so on) and each internal dependency (`orders-domain.workspace = true` → `billing-domain.workspace = true`). In the Rust code, rename the crate paths (`orders_domain` → `billing_domain`), the types, routes and GraphQL names, and the permissions in `domain/src/permissions.rs` (`orders.read_any` → `billing.read_any`). Then replace the example's behaviour with yours.

Keep the example's pattern for callers: every use case takes `actor: &Actor` first and checks it (`require_user`, `require`, `require_owner_or`); handlers pass `CurrentActor` and resolvers `graphql_actor(ctx)`. See [Security](../architecture.md#security).

Names must not clash with other modules:

- REST paths: give the module its own prefix, `/api/v1/invoices`.
- GraphQL: type names (`#[graphql(name = "...")]`) and query and mutation field names must be unique across all modules.

Keep `users-contracts` in `billing/infrastructure/Cargo.toml`, with an adapter like `UsersCustomerDirectory`, only if billing needs the users module. Otherwise delete both.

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

Delete the copied migrations and write the first one with a fresh timestamp:

```sh
touch "modules/billing/infrastructure/migrations/$(date -u +%Y%m%d%H%M%S)_create_invoices.sql"
```

Every table goes in the module's schema (`CREATE TABLE billing.invoices (...)`). Point the SQL in `postgres.rs` at those tables.

## 4. Wire it into the server

- `server/Cargo.toml`: depend on `billing-domain`, `billing-application`, `billing-infrastructure` and `billing-api`.
- `server/src/modules.rs`:
  - add the module's repository to `Adapters` (`invoices: Arc<dyn InvoiceRepository>`), and create it in `Modules::postgres` (`PgInvoiceRepository::new(pool.clone())`) and `Modules::in_memory` (`InMemoryInvoiceRepository::default()`);
  - build `BillingUseCases::new(...)` in `wire`, and return it in a new `pub billing: BillingUseCases` field of `Modules`;
  - add `&billing_infrastructure::MIGRATOR` to `migrators()` and update the array length.
- `server/src/app.rs`: `.merge(billing_api::router(self.modules.billing.clone()))`.
- `server/src/graphql.rs`: add `BillingQuery` to `Query(...)` and `BillingMutation` to `Mutation(...)`, both in the struct definitions and in `build_schema`.

## 5. Grant its permissions (optional)

Admins hold every permission already (`*`). To let another role use the module, add a migration to the access module, `modules/access/infrastructure/migrations/<date -u +%Y%m%d%H%M%S>_grant_billing.sql`:

```sql
UPDATE access.roles SET grants = array_append(grants, 'billing.read_any') WHERE name = 'support';
```

Make the same change in `default_roles()` in `modules/access/infrastructure/src/memory.rs`; a Postgres test checks that the two agree.

## 6. Expose a contract (optional)

If another module will need billing, add `modules/billing/contracts` (start from `modules/users/contracts`): a trait plus plain data types, never domain types. Contract methods take no actor: the calling module has already checked its caller. Implement the trait in `billing-application`, the way `UserDirectoryService` does, and register the crate as in step 2. `server/src/modules.rs` then passes the implementation to the consuming module's infrastructure adapter. The consumer still defines its own port; see [Talking to another module](../architecture.md#talking-to-another-module).

## 7. Test and check

Add end-to-end tests for the new routes, for example `server/tests/api/billing.rs` registered in `server/tests/api/main.rs`. Sign users up with `app.sign_up(...)`, call the routes with `get_as` and `post_as`, and cover each kind of caller: the owner, someone with the permission (`app.user_with_role(...)`), another user, and an anonymous caller. Then:

```sh
cargo xtask architecture                                  # layer rules, migration names, sqlx.toml
UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema # accept the new GraphQL fields
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
docker compose up -d
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test --workspace -- --include-ignored
```
