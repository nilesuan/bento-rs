# Add a module

A module is one business capability together with its data: `users`, `orders`, `billing`. This guide adds a `billing` module, which keeps invoices. A command writes it, with a name in the place of all that an invoice really holds. The steps after it say what each part is for, what to change, and what to add.

First settle, in its issue, [what to decide before you build](../decide-first.md): who may use the module, what it records, what it keeps about users and for how long, what will show that it is used, and, above all, what it is called. Its schema, its resources, its actions and its error codes carry the name, and codes that have shipped never change. The name of a module that is gone, but that a release once held, is taken ([ADR 0126](../adr/0126-a-modules-migrations-go-with-the-module.md)).

## 1. Generate it

```sh
cargo xtask new-module billing --entity invoice
```

`--entity` names one of what the module keeps, such as `invoice` or `line_item`. Leave it out when the module's name is the plural of it: `cargo xtask new-module invoices` keeps invoices. A name that would clash, such as an entity whose REST path or GraphQL type another module has, is refused before anything is written, with the reason.

The command writes these, then formats them, updates the API's snapshots and checks the architecture. `cargo test --workspace` passes as it is.

- **`domain/`**: `Invoice`, with its id, its owner, its name and when it was created; its errors and their codes; its port, `InvoiceRepository`; what policies may name, in `authorization.rs`; and the policy `BillingSelfService`.
- **`application/`**: `CreateInvoice`, `ListInvoices`, and `EraseOwnerInvoices`, which erases a deleted user's invoices (step 6). A use case takes `actor: &Actor` first, and asks its `Authorizer` before it returns or changes anything ([Security](../architecture.md#security)).
- **`infrastructure/`**: the migration that makes `billing.invoices`, and `TABLES`, which says whose rows it holds (step 3); the adapters `PgInvoiceRepository` and `InMemoryInvoiceRepository`; and the contract that both pass.
- **`api/`**: `POST` and `GET /api/v1/invoices`, and in GraphQL `createInvoice` and `invoices`.
- **In the program**: `server/src/billing.rs`, which plugs the module in, the lines that step 4 lists, and end-to-end tests of all this, in `server/tests/api/billing.rs`.

Where the project has changed a file so much that a line has no place in it any more, the command writes the rest, then lists what to add by hand, and where.

## 2. Make it yours

An invoice's name stands for what yours holds. Put that in its place, from the inside out: in the migration, `domain/src/invoice.rs` and its errors; in both adapters and their contract; in `CreateInvoiceInput` and `InvoiceView`, in `application/`; in the wire types, `api/src/dto.rs`; and in the tests of each. The migration is new, so it may change until it is on `main` (rule 10).

Then give the module its use cases. `cargo xtask new-use-case billing GetInvoice` writes one that reads an invoice by its id. For one that changes it, such as `CancelInvoice`, the same command writes all but the change itself ([add a use case](add-a-use-case.md)).

What most modules do not start with, the command leaves out. Take it from the examples, once billing needs it:

| If billing… | Take it from |
| --- | --- |
| releases something behind a feature | `Reorder` in `modules/orders`, and [put a feature behind a flag](../../modules/AGENTS.md#put-a-feature-behind-a-flag) |
| needs another module, such as users for the names of its customers | The port `CustomerDirectory` in `modules/orders`, the adapter `CachedCustomerDirectory` that remembers its answers, and its bridge, `UsersCustomerDirectory` in `server/src/orders.rs` (step 4). Never add another module's crate to billing's `Cargo.toml`: the architecture test refuses it, even as a dev-dependency |
| does work in the background | `modules/files`, and [run work in the background](run-work-in-the-background.md) |
| lets someone change another user's data, or admins change what no one else may | Step 7, which records who did |
| is needed by another module | Step 8 |

What you name yourself must not clash with other modules either:

- REST paths: the module's own prefix, `/api/v1/invoices`.
- GraphQL: type names (`#[graphql(name = "...")]`) and query and mutation field names are unique across all modules.
- Access: the module name in `MODULE_ACCESS` is the prefix of its actions and resources (`billing:`), and policy names are unique across modules.

## 3. Own the data

`modules/billing/infrastructure/sqlx.toml` gives the module its own schema and migration history:

```toml
[migrate]
create-schemas = ["billing"]
table-name = "billing._sqlx_migrations"
```

Keep its `build.rs`. `sqlx::migrate!` embeds the migrations, and the settings in `sqlx.toml`, as the crate compiles, and the script has Cargo compile it again when a migration is added or `sqlx.toml` changes. Without it, an incremental build can leave a new migration out of the binary, without a word. `cargo xtask architecture` checks that every module with migrations has it ([ADR 0055](../adr/0055-a-build-script-watches-the-migrations.md)).

The first migration is `migrations/<UTC timestamp>_create_invoices.sql`. Every table goes in the module's schema, and its primary key is made of UUIDs (`CREATE TABLE billing.invoices (id UUID PRIMARY KEY, ...)`; [ADR 0028](../adr/0028-uuid-primary-keys.md)). `cargo xtask migrations` checks both. Once it is on `main`, it never changes: the next change to the schema is another migration, which `cargo xtask new-migration billing <description>` starts ([guide](change-the-database-schema.md)).

**Say of each table whose rows it holds**, in `TABLES`, in `infrastructure/src/lib.rs`. A deployment may come to serve several organizations, its [tenants](../architecture.md#tenants), and Postgres then hides the rows of each from the others, by these lists:

- **What an organization or its people have**, as most tables hold, is `Table::of_tenants("billing.invoices")`. Such a table has `tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000'`, and an index that begins with it. No query names the column. A name that only one row may have is unique with it: `UNIQUE (tenant_id, number)`.
- **What is the same for all of them**, such as exchange rates, is `Table::of_the_deployment("billing.rates", "the same for everybody")`, with the reason, and needs no such column.

The test in `infrastructure/tests/postgres.rs` fails for a table that the list leaves out. In memory, `platform::tenants::Apart` keeps each tenant's state apart, and the contract's `each_tenant_has_its_own_invoices` has every adapter show that it does: give it each new method of the port.

What nobody should read in the database, or in a backup of it, such as a customer's tax number, goes in an encrypted column. [Encrypt sensitive data](encrypt-sensitive-data.md#3-encrypt-a-column-of-your-module) does it with this module.

## 4. Plug it into the program

The program, `server`, holds one file for each of the project's modules, which implements `framework::Module` for it ([Composition root](../architecture.md#composition-root)). The command wrote billing's, `server/src/billing.rs`:

```rust
/// The billing module: each invoice belongs to the user who created it.
pub struct Billing;

impl Module for Billing {
    type Query = BillingQuery;
    type Mutation = BillingMutation;

    fn manifest(&self) -> Manifest {
        Manifest::new("billing")
            .access(billing_domain::authorization::MODULE_ACCESS)
            .migrations(&billing_infrastructure::MIGRATOR)
            .tables(billing_infrastructure::TABLES)
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<BillingQuery, BillingMutation>> {
        let invoices: Arc<dyn InvoiceRepository> = match host.database {
            Some(database) => Arc::new(PgInvoiceRepository::new(database)),
            None => Arc::new(InMemoryInvoiceRepository::default()),
        };
        let use_cases = BillingUseCases::new(host.authorizer, invoices, host.clock);

        Ok(Parts::new(
            billing_api::router(use_cases.clone()),
            BillingQuery::new(use_cases.clone()),
            BillingMutation::new(use_cases.clone()),
        )
        .user_eraser(use_cases.user_eraser()))
    }
}
```

- `manifest()` says what the module declares. Its name gives it a database and a cache of its own once a setting names one: `BILLING_DATABASE_URL`, `BILLING_CACHE_URL`. What is not listed there does not exist for the rest: policies cannot name billing's actions, and its tables are not made.
- `build(host)` builds the module with what `Host` holds, and returns its API and what else it has for the framework. There is no database in tests, nor for `bento routes`: the module then keeps everything in memory. Each command builds the modules, `bento grant-role` too, so `build` reaches no service: a client of one connects at its first use.

The command added billing to each of these too. Add a module that you write by hand to the same places:

- The root `Cargo.toml`: its four crates, in `members` and in `[workspace.dependencies]`. `server/Cargo.toml` depends on them.
- `server/src/lib.rs`: `mod billing;`, and `.module(billing::Billing)` below the modules that are there. Their order is that in which migrations run, users' data is erased and `bento seed` fills them.
- The tests that go over every module (step 9).

These are for you to add, in `server/src/billing.rs`, if billing needs them:

- **Another module**: implement billing's port in a bridge, with that module's contract, as `UsersCustomerDirectory` does for orders with `host.users`, and give it to `BillingUseCases::new`. `host.notifier` queues an email in the same way ([guide](send-email.md)), and `host.contract::<dyn …>()?` is what another module of the project's offers (step 8).
- **Features**: `.features(billing_domain::features::FEATURES)` in the manifest, and `host.features` for `BillingUseCases::new`, as orders gets it. An optional part gets one, a basic does not ([which is which](../architecture.md#feature-flags)).
- **Background jobs**: `.jobs(billing_domain::jobs::JOBS)` in the manifest, `host.jobs` for `BillingUseCases::new`, and `.job_handlers(use_cases.job_handlers())` on the parts ([guide](run-work-in-the-background.md)). For those that run at set times, `.schedules(billing_domain::jobs::SCHEDULES)` in the manifest too ([how](run-work-in-the-background.md#run-a-job-on-a-schedule)).
- **Webhooks from other systems**: `.incoming_webhooks(billing_domain::webhooks::WEBHOOKS)` in the manifest. Nothing else: the route, the check of who sent it, its feature and the permission come with it ([guide](take-webhooks-from-other-systems.md)).
- **Records of changes** (step 7): its `ChangeLog`, from the same adapter as the repository, as in orders' file, for `BillingUseCases::new`, and `.change_records(use_cases.change_records())` on the parts.
- **Deleting rows that pile up** with use and stop being needed: `.sweep("invoice drafts", use_cases.sweep_drafts())` on the parts, whose use case implements `kernel::Sweep` ([retention](../conventions.md#retention)).
- **When it runs**: without a word, until someone turns it off, with `billing = false` under `[modules]` in `app.toml`, or with `BILLING_ENABLED=false` ([Switches](../architecture.md#switches)). `.off_until_turned_on()` in the manifest has it wait to be turned on instead, and `.always_on()` leaves it no switch. Off, it is still built if it ran before, for its jobs and the data of deleted users, and `host.on` tells it so. Its history of migrations tells that it ran. A module that has none, and yet keeps users' data, such as with another service, says `.built_while_off()`, or the program does not start.
- **Settings of its own**: `host.settings("BILLING").or("PAGE_SIZE", 20)?` reads `BILLING_PAGE_SIZE`. One that is wrong, or that `required` does not find, stops the start with an error that names it. Tell of it in `.env.example`, and give one that is `required` a value for tests in `server/tests/journeys/settings.env`, once you write [journeys](../testing.md#journeys).
- **Sample data**: what `bento seed` puts in a new development database, with `.seed(…)`, as orders does.

## 5. Decide who may use it

Admins may do everything already, through `AdministratorAccess`. Everyone else may do only what a policy allows. The built-in policies in `domain/policies/` are what users get by default, and `MODULE_ACCESS` says which roles each is attached to. The command writes `domain/policies/BillingSelfService.json`, for `authenticated`, which every signed-in user holds:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    {
      "Sid": "YourOwnInvoices",
      "Effect": "Allow",
      "Action": [
        "billing:CreateInvoice",
        "billing:GetInvoice",
        "billing:ListInvoices"
      ],
      "Resource": "urn:bento::billing:invoice/*",
      "Condition": {
        "StringEquals": { "billing:OwnerId": "${principal:Id}" }
      }
    }
  ]
}
```

Take out what users may not do themselves, such as create an invoice. To let `support` read them all, add a read-only policy attached to it, as orders does. Service accounts hold `service`, not `authenticated`, so they get none of it until an admin gives them a role, a group or a policy. Each change to a built-in policy raises `revision` in billing's `MODULE_ACCESS`, once in a pull request ([server/AGENTS.md](../../server/AGENTS.md#rules)): the test `built_ins` fails until you raise it, and step 9 updates its snapshot.

The next startup installs them, and the access module refuses any that names an action, resource type or condition key that `MODULE_ACCESS` does not declare. Admins can write more policies at run time (`PUT /api/v1/policies/{name}`).

## 6. Erase a deleted user's data

When an admin deletes a user (`DELETE /api/v1/users/{id}`), a `users:EraseUserData` job asks every module to erase what it holds about them, through its `kernel::UserEraser` ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)). A module that keeps a user's id or address, as an owner, a customer, an author or a recipient, must have one, or a deleted user's data stays in it. The command writes one that deletes the invoices a deleted user owned. As the module grows, keep it whole:

- **Find all of it.** Every table that holds a user's id or address, and what it points to outside the database, such as a file's content. A row that must be kept, such as an invoice the law says to keep, keeps what it must and loses what names the person; say so in the project's privacy notice.
- **Give the port a method** that deletes it by user, such as `delete_by_owner`, in every adapter, with a check in the port's contract (`infrastructure/tests/contract.rs`): it deletes all of the user's rows, leaves everyone else's, and changes nothing the second time. Deleting many rows, or what is outside the database, goes in batches, or through a job of the module's own, as `files` queues `files:DeleteContent` for each content, by a key that no other file has. A job that finds the user's rows by their id carries `user.until`, and deletes only those created until then, as `files:EraseOwnerFilesUntil` does, through a port method that takes that time, as `FileRepository::some_of_owner` does (see the next point).
- **Implement `UserEraser`** in the application layer, as `application/src/erase_owner.rs` does:

  ```rust
  #[async_trait]
  impl UserEraser for EraseOwnerInvoices {
      async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
          self.invoices
              .delete_by_owner(OwnerId::from_uuid(user.id))
              .await?;
          Ok(())
      }
  }
  ```

  It runs as the system, with no actor and no authorizer: the users module authorized the deletion. It must be idempotent, since the job runs every eraser at least twice: at once, and again once the requests and jobs that were running have ended, for what they wrote meanwhile; and again when any fails. It must not need another module's data, which may be gone already: `user.id`, `user.email` and `user.until` are all it needs; `user.deleted_by`, who deleted the user, is for the users module's record of the deletion ([ADR 0052](../adr/0052-record-an-account-the-erasure-job-deletes-as-the-admins-deletion.md)). Find data by id where you can: someone may sign up again with the address before the job has run, so what you find by the address alone, erase only up to `until`, as the notifications module does with emails that are about no account. It has an equal share of half of each try, as every eraser does: 30 seconds divided by the number of erasers that the modules give, 5 seconds with the six here, about 4.3 once billing's is the seventh. Much to erase goes through a job of the module's own, queued first, so that a step cut short still leaves the rest to it, as `files` does past 100 files. The erasure does not wait for that job, which may run after it has ended, late, or as a copy handed out twice, or a dead one that an admin retries; and, behind an identity provider, the same id comes back: the identity that signs in again after the erasure gets a new account under it. So the job carries `user.until`, and erases only what was created until then, as `files:EraseOwnerFilesUntil` does, with an index that finds it, as `files_owner_idx (owner_id, created_at, id)` does; by the id alone, it would erase what the new account made ([ADR 0094](../adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)). Return `Internal` only for what may pass; the job is tried again, up to 20 times, then waits for an admin at `/api/v1/jobs/dead`. A job of the module's that writes about a user, and may run after the erasure has ended, checks that the user still exists.
- **Give it to the framework**: `BillingUseCases::user_eraser()`, with `.user_eraser(…)` in `server/src/billing.rs` (step 4). Test it with the in-memory adapters, and check end to end that nothing of a deleted user is left, as `server/tests/api/billing.rs` does.

## 7. Record who changes what

Admins read, in one list, who did what to whom. A use case that succeeds leaves a record there, kept for good, in two cases:

- **It changes something that only admins may change until a policy says otherwise**, or who may do what: each time, whoever the caller is ([ADR 0049](../adr/0049-record-every-admin-action.md), [ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)). `UpdateFeature` does, in the features module.
- **It changes a user's data in any other way**: only when someone else does it ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)). `CancelOrder` does, in the orders module. What billing's erasure (step 6) or the `Sweeper` deletes leaves none ([ADR 0049](../adr/0049-record-every-admin-action.md), [ADR 0041](../adr/0041-record-changes-to-who-may-do-what.md)).

The command writes none of this. If billing has a use case of either kind, do what follows. Billing also needs the `ChangeLog` port in `domain/src/ports.rs`, its `list` in both adapters (`platform::database::list_changes` in Postgres), and `application/src/change_records.rs`, as the features module has them.

- **Make the table**, `billing.changes`, in a migration of its own. Every module's has the same columns and indexes, and a trigger that refuses to have a record edited or removed ([ADR 0046](../adr/0046-refuse-edits-to-records-of-changes.md)), so start from the features module's:

  ```sh
  sed 's/features/billing/g' modules/features/infrastructure/migrations/*_create_changes.sql \
    > "$(cargo xtask new-migration billing create_changes)"
  ```

  Then give it `tenant_id`, as in step 3, with `CREATE INDEX changes_tenant_idx ON billing.changes (tenant_id, changed_at, id);`, list it in `TABLES`, and correct its comments, which tell of rollouts. `platform::testing::changes_refuse_edits(&pool, "billing.changes")` checks the trigger, in a test such as the one in the features module's `infrastructure/tests/postgres.rs`.
- **Make the record in the use case**: the caller, the action and the resource as it named them to the authorizer, the time from its `Clock`, and, where it is about someone, their id as its principal, such as the user whose data it is. A resource that the change creates goes by its own URN, not by its collection's, which is what the use case asked on (`urn:bento::billing:invoice/*`):

  ```rust
  let owner = invoice.owner_id().as_uuid();
  let change = (!actor.is(owner)).then(|| {
      Change::new(actor, CANCEL_INVOICE, authorization::invoice(id), now).principal(owner)
  });
  self.invoices.update(&invoice, read, change.as_ref()).await?;
  if let Some(change) = change {
      change.trace();
  }
  ```

  Where every success is recorded, there is no `then`: the use case always makes the `Change`, and the port takes it as `&Change`. Once the record is saved, `trace` copies it to the logs.
- **Save it with the change**, in one transaction, so that neither is ever there without the other: the Postgres adapter calls `platform::database::record_change(&mut tx, CHANGES, change)` before it commits, where `CHANGES` is `"billing.changes"`. The port's contract checks both adapters, as orders' `records_who_cancelled_each_order` and `a_duplicate_record_leaves_the_order_as_it_was` do.
- **Show it to admins**: `BillingUseCases::change_records()` gives what the `ChangeLog` port reads to the one list, once `server/src/billing.rs` passes it on (step 4) ([ADR 0047](../adr/0047-one-list-of-every-modules-changes.md)). Check it end to end in `server/tests/api/changes.rs`: that an admin's act on a user's invoice is in the list, and the user's own is not.

A record outlives the user it names, and an erasure leaves it as it is. So it holds ids and resource names only, never an address, a name or an amount, and a resource's name never holds any of these.

## 8. Expose a contract (optional)

If another module will need billing, add `modules/billing/contracts` (start from `modules/users/contracts`): a trait plus plain data types, never domain types, such as `InvoiceTotals`. Contract methods take no actor: the calling module has already checked its caller. Implement the trait in `billing-application`, the way `UserDirectoryService` does, and add the crate to the root `Cargo.toml` and to `server/Cargo.toml`, beside billing's others.

Only `server` uses it. Billing offers it on its parts, `.contract::<dyn InvoiceTotals>(use_cases.invoice_totals())` in `server/src/billing.rs`. The module that needs it defines a port of its own, and a bridge in its own file there implements that port with `host.contract::<dyn InvoiceTotals>()?`. `server/src/lib.rs` lists billing first: the start stops if it does not. See [Talking to another module](../architecture.md#talking-to-another-module).

## 9. Test and check

The command writes end-to-end tests of its routes and fields, in `server/tests/api/billing.rs`, registered in `server/tests/api/main.rs`. Add yours to them: sign users up with `app.sign_up(...)`, call the routes with `get_as` and `post_as`, and cover each kind of caller: the owner, someone a policy allows (`app.user_with_role(...)`), another user, and an anonymous caller.

Some of the tests in `server/tests/api/` list what every module declares. The commands add billing's part, and you add that of what you write by hand:

- `refusals.rs`: each route and field has its rows, one for each action that it asks for, `world` makes what they name, and `STATE` holds the lists that show what they change ([testing](../testing.md#writing-tests)). If billing keeps a feature, turn it on in `SETUP`.
- `openapi.rs`: `PATHS`, `OPERATIONS` and `LISTS` count the paths, operations and paged lists.
- `queries.rs`: `LISTS` has a row for each list, with the requests that make a row of it, and `server/queries.txt` says how many queries each makes of the database, which may not grow with its rows ([testing](../testing.md#writing-tests)). Once yours asks for more than the command wrote, such as what its rows need from another module, the number there changes.

Then:

```sh
cargo xtask architecture                                  # layer rules, migration names, sqlx.toml, build.rs
cargo xtask migrations                                    # the new migrations keep a running release working
UPDATE_SNAPSHOTS=1 cargo test -p server --test api built_ins # accept the changed built-in policies
UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema # accept the new GraphQL fields
UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi # accept the new REST routes
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
docker compose up -d
DATABASE_URL=postgres://bento:bento@localhost:5432/bento UPDATE_SNAPSHOTS=1 cargo test -p server --test api -- --ignored queries # accept how many queries the new lists make
DATABASE_URL=postgres://bento:bento@localhost:5432/bento cargo test --workspace -- --include-ignored
```

Then update what describes the modules:

- [architecture.md](../architecture.md): its table and its drawing of [modules](../architecture.md#modules), its tables of [actions, condition keys and built-in policies](../architecture.md#what-they-may-do), of [bridges](../architecture.md#talking-to-another-module), if billing has one, of [what is deleted after a retention period](../architecture.md#data), if the `Sweeper` deletes rows of billing's, and of [what each module erases](../architecture.md#erasing-a-user), the [HTTP surface](../architecture.md#http-surface), and, if billing records changes, the paragraph "Changes are recorded" under [What they may do](../architecture.md#what-they-may-do);
- `README.md`: its table of modules, with a picture for billing if you keep Bento's; and [what is included](../whats-included.md), which counts them;
- the root's `AGENTS.md`: "What this is" and "Where things are". Cut as many bytes there as you add: the root's and those on the way to any one folder may hold 32,768 bytes together, and are nearly there. Then run `cargo xtask architecture` again, which checks it;
- `docs/product/`, if your project keeps it: the [data inventory](../product/privacy.md#data-inventory), for what billing keeps about users and what it records, the [data model](../product/data-model.md), the [API contract](../product/api-contract.md), the [C4 views](../product/c4.md) and the [threat model](../product/threat-model.md). There too, if billing keeps records of changes, add it to the modules that the revoke on `<module>.changes` names, under [two database roles](../product/build-and-deployment.md#two-database-roles). If your project uses those roles and the optional revokes, run them for billing once its migrations have run: the one on `billing._sqlx_migrations` whatever billing keeps, and the one on `billing.changes` if it keeps records;
- `CHANGELOG.md`: an entry in its Unreleased section.
