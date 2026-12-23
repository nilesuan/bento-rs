# Add a module

A module is one business capability together with its data: `users`, `orders`, `billing`. This guide creates a `billing` module by copying `orders`, the example that has every layer except a contracts crate.

First settle, in its issue, [what to decide before you build](../decide-first.md): what the module is called, who may use it, what it records, what it keeps about users and for how long, and what will show that it is used.

## 1. Copy the example

```sh
cp -R modules/orders modules/billing
```

In the copied `Cargo.toml` files, rename each package (`orders-domain` → `billing-domain`, and so on) and each internal dependency (`orders-domain.workspace = true` → `billing-domain.workspace = true`). In the Rust code, rename the crate paths (`orders_domain` → `billing_domain`), the types, routes and GraphQL names, the `path` and `tag` of each `#[utoipa::path]` in `api/src/rest.rs`, the error codes in `domain/src/error.rs` (`orders.not_found` → `billing.not_found`), and what `domain/src/authorization.rs` declares: the module name in `MODULE_ACCESS`, the actions (`orders:GetOrder` → `billing:GetInvoice`), the resource type (`order` → `invoice`), the condition keys, and the built-in policies in `domain/policies/` (`OrdersSelfService` → `BillingSelfService`). Then replace the example's behaviour with yours.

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

And it brings the record of what someone does to another user's data ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)): `CancelOrder` records a cancel of someone else's order, `OrderRepository::update` saves the record in `orders.changes`, and `OrdersUseCases::change_records`, with `application/src/change_records.rs`, gives what the `ChangeLog` port reads to the one list of changes. Keep them, renamed, if billing does anything that is recorded, as step 7 says. Otherwise delete them, with their checks in the tests.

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

Delete the copied migrations, but keep their folder, and start the first one, which gets a fresh timestamp:

```sh
cargo xtask new-migration billing create_invoices
```

Every table goes in the module's schema, and its primary key is made of UUIDs (`CREATE TABLE billing.invoices (id UUID PRIMARY KEY, ...)`; [ADR 0028](../adr/0028-uuid-primary-keys.md)). `cargo xtask migrations` checks both. Point the SQL in `postgres.rs` at those tables.

## 4. Wire it into the server

- `server/Cargo.toml`: depend on `billing-domain`, `billing-application`, `billing-infrastructure` and `billing-api`.
- `server/src/modules.rs`:
  - if billing needs another module, implement billing's port in a bridge, `server/src/bridges/billing.rs` (with `pub mod billing;` in `server/src/bridges.rs`), using that module's contract, as `bridges/orders.rs` does for orders, and give it to `BillingUseCases::new`;
  - add the module's repository to `Adapters` (`invoices: Arc<dyn InvoiceRepository>`), and create it in `Modules::postgres` on the module's database (`PgInvoiceRepository::new(database("billing")?)`) and in `Modules::in_memory_with_revoked_tokens`, which every in-memory start goes through (`InMemoryInvoiceRepository::default()`);
  - build `BillingUseCases::new(authorizer.clone(), ...)` in `wire`, and return it in a new `pub billing: BillingUseCases` field of `Modules`;
  - add `billing_domain::authorization::MODULE_ACCESS` to `catalog()`, so that policies may name billing's actions and the module's built-in policies are installed;
  - if billing releases features, add `billing_domain::features::FEATURES` to `feature_catalog()`, and pass the flags to `BillingUseCases::new` as orders gets them;
  - if billing runs background jobs, add `billing_domain::jobs::JOBS` to `job_catalog()`, pass `queue` (the `kernel::Jobs`) to `BillingUseCases::new`, and add `billing.job_handlers()` to `job_handlers`, as files does ([guide](run-work-in-the-background.md));
  - if billing keeps anything about users, add `("billing", billing.user_eraser())` to `erasers`, after identity's (step 6);
  - if billing records changes, add its `ChangeLog` to `Adapters` beside the repository, from the same adapter, as orders' `order_changes` is, pass it to `BillingUseCases::new`, and add `("billing", billing.change_records())` to `changes`, so that admins read them in the one list of changes (step 7);
  - add `("billing", &billing_infrastructure::MIGRATOR)` to `migrations()` and update the array length. The name gives the module its database and cache, and its own settings: `BILLING_DATABASE_URL`, `BILLING_CACHE_URL`.
- `server/src/retention.rs`, if some of billing's rows pile up with use and stop being needed: the `Sweeper` runs the use case that deletes them ([retention](../conventions.md#retention)).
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
      "Action": ["billing:GetInvoice", "billing:ListInvoices", "billing:CancelInvoice"],
      "Resource": "urn:bento::billing:invoice/*",
      "Condition": {
        "StringEquals": { "billing:CustomerId": "${principal:Id}" }
      }
    }
  ]
}
```

The next startup installs them, and the access module refuses any that names an action, resource type or condition key that `MODULE_ACCESS` does not declare. Admins can write more policies at run time (`PUT /api/v1/policies/{name}`).

Built-in policies are new, so raise `BUILT_INS_REVISION` in `server/src/modules.rs` by one ([ADR 0040](../adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)). The test `built_ins` fails until you do, and step 9 updates its snapshot.

## 6. Erase a deleted user's data

When an admin deletes a user (`DELETE /api/v1/users/{id}`), a `users:EraseUserData` job asks every module to erase what it holds about them, through its `kernel::UserEraser` ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)). A module that keeps a user's id or address, as an owner, a customer, an author or a recipient, must have one, or a deleted user's data stays in it.

- **Find all of it.** Every table that holds a user's id or address, and what it points to outside the database, such as a file's content. A row that must be kept, such as an invoice the law says to keep, keeps what it must and loses what names the person; say so in the project's privacy notice.
- **Add a port method** that deletes it by user, in every adapter, with a check in the port's contract (`infrastructure/tests/contract.rs`): it deletes all of the user's rows, leaves everyone else's, and changes nothing the second time. Deleting many rows, or what is outside the database, goes in batches, or through a job of the module's own, as `files` queues `files:DeleteContent` for each content, by a key that no other file has. A job that finds the user's rows by their id carries `user.until`, and deletes only those created until then, as `files:EraseOwnerFilesUntil` does, through a port method that takes that time, as `FileRepository::some_of_owner` does (see the next point).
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

  It runs as the system, with no actor and no authorizer: the users module authorized the deletion. It must be idempotent, since the job runs every eraser at least twice: at once, and again once the requests and jobs that were running have ended, for what they wrote meanwhile; and again when any fails. It must not need another module's data, which may be gone already: `user.id`, `user.email` and `user.until` are all it needs; `user.deleted_by`, who deleted the user, is for the users module's record of the deletion ([ADR 0052](../adr/0052-record-an-account-the-erasure-job-deletes-as-the-admins-deletion.md)). Find data by id where you can: someone may sign up again with the address before the job has run, so what you find by the address alone, erase only up to `until`, as the notifications module does with emails that are about no account. It has an equal share of half of each try, as every module's eraser does: 30 seconds divided by the number of erasers in `erasers`, 5 seconds with the template's six, about 4.3 once billing's is the seventh. Much to erase goes through a job of the module's own, queued first, so that a step cut short still leaves the rest to it, as `files` does past 100 files. The erasure does not wait for that job, which may run after it has ended, late, or as a copy handed out twice, or a dead one that an admin retries; and, behind an identity provider, the same id comes back: the identity that signs in again after the erasure gets a new account under it. So the job carries `user.until`, and erases only what was created until then, as `files:EraseOwnerFilesUntil` does, with an index that finds it, as `files_owner_idx (owner_id, created_at, id)` does; by the id alone, it would erase what the new account made ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)). Return `Internal` only for what may pass; the job is tried again, up to 20 times, then waits for an admin at `/api/v1/jobs/dead`. A job of the module's that writes about a user, and may run after the erasure has ended, checks that the user still exists.
- **Offer it** from `BillingUseCases::user_eraser()`, and add it to `erasers` in `server/src/modules.rs` (step 4). Test it with the in-memory adapters, and check end to end, in `server/tests/api/erasure.rs`, that nothing of a deleted user is left.

## 7. Record who changes what

Admins read, in one list, who did what to whom. A use case that succeeds leaves a record there, kept for good, in two cases:

- **It changes something that only admins may change until a policy says otherwise**, or who may do what: each time, whoever the caller is ([ADR 0049](../adr/0049-record-every-admin-action.md), [ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). `UpdateFeature` does, in the features module.
- **It changes a user's data in any other way**: only when someone else does it ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)). `CancelOrder` does, and the copy brings it. What billing's erasure (step 6) or the `Sweeper` deletes leaves none ([ADR 0049](../adr/0049-record-every-admin-action.md), [ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)).

If billing has a use case of either kind, do what follows. A module without orders' parts for this, because it was not copied from orders or deleted them in step 1, also needs the `ChangeLog` port in `domain/src/ports.rs`, its `list` in both adapters (`platform::database::list_changes` in Postgres), and `application/src/change_records.rs`, as the features module has them.

- **Make the table**, `billing.changes`, in a migration of its own. Every module's has the same columns and indexes, and a trigger that refuses to have a record edited or removed ([ADR 0046](../adr/0046-refuse-edits-to-records-of-changes.md)), so start from the features module's:

  ```sh
  sed 's/features/billing/g' modules/features/infrastructure/migrations/*_create_changes.sql \
    > "$(cargo xtask new-migration billing create_changes)"
  ```

  Then correct its comments, which tell of rollouts. In `infrastructure/tests/postgres.rs`, `platform::testing::changes_refuse_edits(&pool, "billing.changes")` checks the trigger.
- **Make the record in the use case**: the caller, the action and the resource as it named them to the authorizer, the time from its `Clock`, and, where it is about someone, their id as its principal, such as the user whose data it is. A resource that the change creates goes by its own URN, not by its collection's, which is what the use case asked on (`urn:bento::billing:invoice/*`):

  ```rust
  let customer = invoice.customer_id().as_uuid();
  let change = (!actor.is(customer)).then(|| {
      Change::new(actor, CANCEL_INVOICE, authorization::invoice(id), now).principal(customer)
  });
  self.invoices.update(&invoice, read, change.as_ref()).await?;
  if let Some(change) = change {
      change.trace();
  }
  ```

  Where every success is recorded, there is no `then`: the use case always makes the `Change`, and the port takes it as `&Change`. Once the record is saved, `trace` copies it to the logs.
- **Save it with the change**, in one transaction, so that neither is ever there without the other: the Postgres adapter calls `platform::database::record_change(&mut tx, CHANGES, change)` before it commits, where `CHANGES` is `"billing.changes"`. The port's contract checks both adapters, as orders' `records_who_cancelled_each_order` and `a_duplicate_record_leaves_the_order_as_it_was` do.
- **Show it to admins**: `BillingUseCases::change_records()` gives what the `ChangeLog` port reads to `changes`, in `server/src/modules.rs` (step 4), and so to the one list ([ADR 0047](../adr/0047-one-list-of-every-modules-changes.md)). Check it end to end in `server/tests/api/changes.rs`: that an admin's act on a user's invoice is in the list, and the user's own is not.

A record outlives the user it names, and an erasure leaves it as it is. So it holds ids and resource names only, never an address, a name or an amount, and a resource's name never holds any of these.

## 8. Expose a contract (optional)

If another module will need billing, add `modules/billing/contracts` (start from `modules/users/contracts`): a trait plus plain data types, never domain types. Contract methods take no actor: the calling module has already checked its caller. Implement the trait in `billing-application`, the way `UserDirectoryService` does, and register the crate as in step 2. Only `server` uses it: the consuming module defines its own port, and a bridge in `server/src/bridges/` implements that port with billing's contract. See [Talking to another module](../architecture.md#talking-to-another-module).

## 9. Test and check

Add end-to-end tests for the new routes, for example `server/tests/api/billing.rs` registered in `server/tests/api/main.rs`. Sign users up with `app.sign_up(...)`, call the routes with `get_as` and `post_as`, and cover each kind of caller: the owner, someone a policy allows (`app.user_with_role(...)`), another user, and an anonymous caller.

Some of the tests in `server/tests/api/` list what every module declares, and fail until billing's part is in them:

- `refusals.rs`: give each route and field its rows, one for each action that it asks for, make in `World::new` what they name, and add to `STATE` the lists that show what they change ([testing](../testing.md#writing-tests)). If billing keeps a feature, turn it on in `SETUP`.
- `openapi.rs`: raise `PATHS`, `OPERATIONS` and `LISTS` by the paths, operations and paged lists that billing adds.
- `access.rs`: add billing's built-in policies to the names of all of them, and the self-service one to those of the role `authenticated`.
- `features.rs`, if billing keeps a feature: add it where a test compares the whole list of features, or reads the first one.

Then:

```sh
cargo xtask architecture                                  # layer rules, migration names, sqlx.toml, build.rs
cargo xtask migrations                                    # the new migrations keep a running release working
UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins # accept the new built-in policies
UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema # accept the new GraphQL fields
UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi # accept the new REST routes
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
docker compose up -d
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test --workspace -- --include-ignored
```

Then update what describes the modules:

- [architecture.md](../architecture.md): its tables of [modules](../architecture.md#modules), of [actions, condition keys and built-in policies](../architecture.md#what-they-may-do), of [bridges](../architecture.md#talking-to-another-module), if billing has one, of [what is deleted after a retention period](../architecture.md#data), if the `Sweeper` deletes rows of billing's, and of [what each module erases](../architecture.md#erasing-a-user), the [HTTP surface](../architecture.md#http-surface), and, if billing records changes, the paragraph "Changes are recorded" under [What they may do](../architecture.md#what-they-may-do);
- `README.md`: its diagram, its list and its counts of modules;
- the root's `AGENTS.md`: "What this is" and "Where things are". Cut as many bytes there as you add: the root's and those on the way to any one folder may hold 32,768 bytes together, and are nearly there. Then run `cargo xtask architecture` again, which checks it;
- `docs/product/`, if your project keeps it: the [data inventory](../product/privacy.md#data-inventory), for what billing keeps about users and what it records, the [data model](../product/data-model.md), the [API contract](../product/api-contract.md), the [C4 views](../product/c4.md) and the [threat model](../product/threat-model.md). There too, if billing keeps records of changes, add it to the modules that the revoke on `<module>.changes` names, under [two database roles](../product/build-and-deployment.md#two-database-roles). If your project uses those roles and the optional revokes, run them for billing once its migrations have run: the one on `billing._sqlx_migrations` whatever billing keeps, and the one on `billing.changes` if it keeps records;
- `CHANGELOG.md`: an entry in its Unreleased section.
