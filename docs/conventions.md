# Conventions

How code is written here. [architecture.md](architecture.md) covers what goes where; this page covers style.

Rust code follows the [Rust Style Guide](https://doc.rust-lang.org/style-guide/), which `cargo fmt` applies with its default settings, and passes the lints that [clippy](https://doc.rust-lang.org/clippy/) turns on by default, with those that the root `Cargo.toml` adds. CI refuses code of the workspace that does not, which leaves out only the fuzz targets. What they leave open is below.

## Naming

The [glossary](glossary.md) says what a port, an adapter, a bridge and most of the others are.

| Thing | Convention | Example |
| --- | --- | --- |
| Module | what it manages, a noun | `users`, `orders`, `identity`, `notifications` |
| Crate | `<module>-<layer>`; code calls each of Bento's own that too, and its package `bento-<module>-<layer>` ([ADR 0117](adr/0117-ship-bento-as-packages.md)) | `orders-application`; `bento-users-application` |
| Use case | verb-noun struct with `new` and `execute`, in `verb_noun.rs` | `PlaceOrder` in `place_order.rs` |
| Use-case input / output | `<UseCase>Input` / `<Entity>View` | `PlaceOrderInput`, `OrderView` |
| Bundle of a module's use cases | `<Module>UseCases` | `UsersUseCases` |
| Storage port | `<Noun>Repository` | `OrderRepository` |
| Lookup port | a role noun from the module's own vocabulary | `CustomerDirectory` |
| Adapter | technology or source, then the port | `PgUserRepository`, `InMemoryUserRepository`, `CachedCustomerDirectory` |
| Bridge | the module it calls, then the port, in the file that plugs the module whose port it is into the program, or, for Bento's own, in `framework/src/bridges/<that module>.rs` | `UsersCustomerDirectory` in `server/src/orders.rs` |
| Wire type | `<Entity>Dto`, `<UseCase>Request` | `UserDto`, `PlaceOrderRequest` |
| GraphQL type name | set explicitly, without the `Dto` suffix | `#[graphql(name = "User")]` |
| Error code | `<module>.<snake_case>` | `orders.already_cancelled` |
| Action | `<module>:<VerbNoun>`, a constant in the module's `domain/src/authorization.rs` | `orders:CancelOrder` (`CANCEL_ORDER`) |
| Resource | a URN, `urn:bento:<tenant>:<module>:<type>/<id>`, built with `kernel::urn` by a function in `authorization.rs`, which leaves the tenant empty: the authorizer fills it in | `urn:bento::orders:order/<id>` (`order(id)`) |
| Condition key | `<module>:<PascalCase>`, a constant in `authorization.rs` | `orders:CustomerId` (`CUSTOMER_ID`) |
| Feature | `<module>:<PascalCase>`, a constant in the module's `domain/src/features.rs`; never reused | `orders:Reorder` (`REORDER`) |
| Built-in policy | `<Module><Purpose>`, PascalCase, unique across modules, a JSON file in `domain/policies/` | `OrdersSelfService`, `OrdersReadOnlyAccess` |
| Role | lower-case snake_case | `admin`, `support` |
| REST path | `/api/v1/<plural>`, `/{id}`, actions as `POST /{id}/<verb>` | `POST /api/v1/orders/{id}/cancel` |
| GraphQL field | camelCase; singular for one item, plural for lists; mutations start with a verb. Unique across modules. | `order`, `orders`, `placeOrder` |
| Test | a sentence about behaviour | `refuses_an_email_that_is_already_taken` |

## Domain modelling

- Make invalid states unrepresentable. Fields are private; values are created by constructors that validate (`Email::parse`, `Order::place`). `restore` exists only for repository adapters rebuilding stored data.
- Give anything with rules a value object (`Email`, `UserName`).
- When a value's rules tighten, rows that an earlier release stored may break them. Give the value a `from_stored`, which turns what earlier releases accepted into what the new rules allow, and have its adapter read with it, so that no stored row stops loading: `UserName::from_stored` reads a line separator as a space. Where a row is found by the value, or something is sent to it, keep it as it was stored, and change only what people see: `Email::from_stored` accepts an invisible character, and `Email`'s `Display` shows it as U+FFFD ([ADR 0127](adr/0127-refuse-invisible-characters-in-email-addresses.md)).
- Identifiers are newtypes over UUIDv7 (`UserId::generate()`), so they sort by creation time. Each is its table's primary key: every table's key is made of UUIDs, and what callers look a row up by, such as a role's name, is a unique column beside it ([ADR 0028](adr/0028-uuid-primary-keys.md)). Two kinds of id are derived instead, as version 8 UUIDs: a built-in role's or policy's, from its name, so that it is the same everywhere; and a provider's user's, from the provider's issuer and the user's subject, so that first calls that race make one user ([ADR 0015](adr/0015-identity-providers.md)).
- Time comes from the injected `Clock`; never call `Timestamp::now()` in domain or application code. A time is a `kernel::Timestamp`, and a span of time a `kernel::TimeDelta`. At the edges, a DTO's time is a `web::DateTime`, and a `timestamptz` is bound and read as a `platform::database::PgTimestamp` ([ADR 0058](adr/0058-hold-times-in-the-kernels-own-types.md)).
- Money is an integer number of cents (`i64`).
- State changes are methods that enforce their rules and return a domain error when they don't hold (`Order::cancel`).
- A change decided on what was read is saved only if the row still holds what was read, so that it never overwrites a change made since. The port's write takes what was read, and fails with `<module>.changed_concurrently` when it no longer holds; the use case then decides once more, from a new read. `CancelOrder` passes `OrderRepository::update` the status it read, so of two cancels at once, the second answers `orders.already_cancelled`. A start that installs the built-in roles and policies decides up to five times, since several servers may start at once ([ADR 0122](adr/0122-read-a-built-in-again-when-another-server-wrote-it-first.md)). When the client read what the change was decided on, as an admin who edits a rollout did, the change carries what the client read, as an opaque `expectedVersion` that an answer gave, and the use case does not decide again: it answers 409 `<module>.changed_concurrently`, and the client reads again and decides again ([ADR 0083](adr/0083-refuse-a-rollout-change-made-from-a-stale-read.md)).

## Authorization

- A use case that reads or changes data takes `actor: &Actor` as its first argument and asks its `Authorizer` before it returns or changes anything. Only a feature check may come first, and loading the resource when policies test its facts, as `GetOrder` does; nothing else is done with it until the authorizer answers. Transports never decide; they pass `CurrentActor` or `graphql_actor(ctx)` along. The exceptions are identity's flows that prove who the caller is (sign-up, sign-in, sessions, email links, the token endpoint), and use cases that only a bridge or the system calls ([ADR 0033](adr/0033-who-authorizes.md)).
- Ask about the most specific resource you know: `GET_ORDER.on(order(id))`, not `ALL_ORDERS`, so that policies can name one resource. Add the facts a policy may test with `.with(KEY, value)`; for an entity, give the module a helper that builds the whole request (`on_order(GET_ORDER, &order)`). A list is the exception: it asks about each item on its page on the list's resource, with the item's facts (`on_listed_order(GET_ORDER, &order)`), so that a refusal names no item ([Lists](#lists)).
- Mark an action with which somebody could give themselves, or another, more than they have, where you declare it: `Action::new("billing:LendAccount").decides_access()`. Where the settings list who may be an admin, nobody else may then do it ([ADR 0183](adr/0183-list-who-may-be-an-admin-in-the-settings.md)).
- For data that belongs to someone, use `authorize_or_hide(actor, &request, NotFound)`: callers who may not see it get the resource's 404, so they cannot tell it exists. When someone may see a resource but not change it, a 403 is fine.
- Take the acting user from the actor (`actor.require_user()?`), never from the request body. A `customerId` in a body would let anyone act for anyone. `require_user` refuses service accounts too, with a 403: use it where the caller must be a person, such as the owner of what it creates. To record who acted, a user or a service account, use `actor.principal_id()`.
- Who may do what belongs in policies, not in code: no `if actor is admin`. Ownership is a condition (`"orders:CustomerId": "${principal:Id}"`) in a built-in policy attached to `authenticated`.
- Declare every action, resource type and condition key in `MODULE_ACCESS`; the access module refuses policies that name anything else.
- Built-in policies are JSON files in `domain/policies/`, registered in `MODULE_ACCESS` with the roles they are attached to (`attach_to`). Changing the file changes the policy at the next startup.
- Calls between modules, through bridges, carry no actor. The module that the caller called decides.
- `Actor::system()` is for the command line and background jobs only. It is allowed everything.

## Feature flags

- A use case behind a feature asks first, `self.features.require(actor, REORDER).await?`, so that a caller it is off for learns nothing else. One that runs before its caller has signed in asks `require_for_anyone`, and leaves the caller to the use case that learns who they are. Transports and adapters never check a feature.
- Describe what turning the feature on changes: the description is what an admin reads before deciding.
- Leave the code for off as it was until the feature is removed, so that turning it off gives users back what they had.
- An optional part of a module, which not every project wants, has a feature that stays: declare it `.lasting()`, as `identity:ConnectedApps` is. Any other goes once it is on for everyone. Declare one for what the server does by itself, as in a job, `.all_or_nothing()` too, as `files:SweepUnusedContent` is.
- Work that a use case queues for a feature asks `may_be_on` as it is queued, and `still_on` at its turn ([guide](guides/run-work-in-the-background.md#work-behind-a-feature)).
- A feature says whether something is released, never who may use it: that is a policy.

## Errors

- **Domain**: one `thiserror` enum per module (`UserError`). Its `From<UserError> for AppError` impl is the single place that assigns kinds and stable codes.
- **Application**: return `Result<_, AppError>` and use `?`; domain errors convert automatically.
- **Infrastructure**: map known database errors to domain errors (a unique violation becomes `UserError::EmailTaken`) and anything unexpected to `AppError::internal(err)`. A limit of the adapter's own on a wait for a database gives `platform::busy::OutOfTime` as that error, so that the request gets a 503, not a 500 ([a busy database](architecture.md#a-busy-database)).
- **API**: REST handlers return `ApiResult<_>` and use `?`. GraphQL resolvers use `.map_err(graphql_error)`. A GraphQL lookup that finds nothing returns `null`, not an error. A field of type `Int`, 32 bits, whose value is wider in Rust and may not fit, such as a row stored before its limit, goes through a resolver that calls `web::graphql_int`, which answers a field error rather than a number `Int` cannot hold. The resolvers that return its object wrap it in `web::NullableIntObject`, and a page of them in `web::NullableIntConnection`, so that the object comes back `null`, as the specification has a non-null field's error do, rather than without the field; the schema then lets it be `null` there. `build_schema` registers `web::NullableIntPropagation`, which makes that hold in every selection of the object under one response key. A field that hashes or checks a password, or sends an email, takes `#[graphql(guard = "Costly")]`, and a second such field in the same HTTP request fails with `graphql.too_many_costly_fields`.
- **Startup**: `anyhow` is used only in `framework` and `server`, for what stops the program as it starts.
- **Panics**: a panic fails the request or the job it happens in, so clippy refuses indexing, slicing and `panic!` outside tests ([ADR 0063](adr/0063-refuse-indexing-slicing-and-panic-outside-tests.md)), as it refuses `unwrap()`. Use `get()`, `split_at_checked`, an iterator or a pattern, or `expect("why this cannot fail")` for a real invariant. A test crate whose helpers index or panic allows the lints at its root, with a comment that says why.
- `Display` of an `AppError` is safe to show a client; its `Debug` (with the source) is for logs.
- **A message that sends its reader to a document of Bento's gives its address**, in an error, a log or what a command prints: `kernel::document!("docs/product/runbook.md#rb-05-handle-dead-jobs")`, never the path alone. A project has no `docs/`, and whoever runs a server may have only its image. In `server` and `modules/orders`, whose code projects copy, the message says itself what to do ([ADR 0236](adr/0236-give-the-address-of-a-document-that-a-message-names.md)).

## Lists

- A list that grows with use is paged ([ADR 0018](adr/0018-keyset-pagination.md)). Its port method takes a `PageRequest` and returns a `Page<T>`: `async fn list_by_owner(&self, owner_id: OwnerId, page: PageRequest) -> Result<Page<File>, AppError>`. A list that admins write and that stays small, such as roles, may return a `Vec`.
- Build the `PageRequest` at the edge, with `PageRequest::new(limit, after, before)` in a handler and `web::graphql_page(first, after, last, before)` in a resolver, so that a use case never sees a bad limit or cursor. The use case authorizes first, with the facts it filters by: `let permissions = self.authorizer.authorize_first(actor, &request).await?;`. Once it has the page, it asks about each item on it, for the list's action and the item's read action, with the item's facts, in one `permissions.authorize_each(&requests)`, and a refusal refuses the page: a policy that hides an item from a read must hide it from the list too ([ADR 0071](adr/0071-ask-about-each-item-a-list-returns.md)). Both are decided with one read of the caller's policies ([ADR 0234](adr/0234-read-the-callers-policies-once-for-a-list.md)), so let nothing slow come between them but the page. Only then does it turn entities into views with `page.map(…)`.
- Order a list by a unique key, `kernel::TimeAndId` (its time, then its id), and give both adapters one function for an item's key: `pub(crate) fn sort_key(file: &File) -> TimeAndId`, in `postgres.rs`.
  - **Postgres:** build the query with `sqlx::QueryBuilder`, end it with `platform::database::push_page(&mut query, &page, ("created_at", "id"), filtered)`, and turn the rows into the page with `page.page(rows, sort_key)`. Narrow it by a text that the caller sent with `push_equals(&mut query, "kind", kind)`: Postgres refuses a bound text that holds a NUL, which a caller can send. Read from `reader()` (rule 4).
  - **In memory:** `page.read(items, crate::postgres::sort_key)`.
  - **Index:** the filter's columns, then the time, then the id: `(owner_id, created_at, id)`.
- REST returns `Json(PageDto::new(page))`, with `limit`, `after` and `before` in its query. GraphQL returns `Connection<String, Dto>`, from `web::connection(page)`, with `first`, `after`, `last` and `before`.
- A list in another order needs a key of its own: a type that implements `CursorKey` (the trait's documentation has an example), unique for each item (end it with the id), with a kind that no other key uses. `push_page` writes the condition for `TimeAndId` only, so the adapter writes its key's, in the same shape. If the key holds a time, ask `PgTimestamp::holds` before you bind it, as `push_page` does: a client can make up a cursor whose time Postgres refuses, and the list must answer it as in memory, not with a 500.
- A list made of other lists, such as the audit module's of every module's records of changes, reads a page from each with the same `PageRequest`, and joins them with `page.merge(pages, sort_key)` ([ADR 0047](adr/0047-one-list-of-every-modules-changes.md)). Every list must be in the order of that key, with keys unique across all of them. The merged page's cursor is then a cursor of each list.
- A list makes as many queries for many rows as for few ([ADR 0235](adr/0235-keep-how-many-queries-each-list-makes.md)). Load what its rows need in one query, with `WHERE id = ANY($1)`, and ask another module once for all of them, as access does for the members of a group with `KnownPrincipals::find_all(&ids)`. Ask for nothing in a loop over the rows, nor in a GraphQL field of an item, which runs for each of them. `server/queries.txt` says how many queries each list makes, and a test counts them ([testing](testing.md#writing-tests)).

## Jobs

- Work that can wait, or that must outlast a failure of what it calls, is a job ([ADR 0019](adr/0019-background-jobs.md), [guide](guides/run-work-in-the-background.md)). Never `tokio::spawn` it from a use case or a handler: nothing would retry it, and a restart would lose it.
- A kind of job is a `kernel::JobKind` in `domain/src/jobs.rs`, named `<module>:<Job>` (`files:DeleteContent`), listed in the module's `JOBS`. Its handler implements `kernel::JobHandler` in the application layer, next to the use cases, and the module's `<Module>UseCases::job_handlers()` lists it. Identity's are listed by a free function, `identity_application::job_handlers`, instead: the same whoever keeps the accounts, so that the jobs queued before a project moved to an identity provider still run ([ADR 0093](adr/0093-list-revoked-tokens-later-when-the-list-cannot.md)).
- A payload is a small `Serialize` struct of ids and values, never a whole record and never a secret: the job reads what is current when it runs, and admins read the payloads of the jobs that die.
- Queue a job once the change it follows is saved. A handler is idempotent, acts as `Actor::system()`, and returns `Internal` for what may pass (it is tried again), `AppError::too_many_requests` to run later with no try counted, and any other kind for what never will (it dies at once).
- What begins at set times is a `kernel::Schedule` beside its kind, listed in the module's `SCHEDULES`, and behind a feature that is `all_or_nothing()` ([ADR 0225](adr/0225-run-jobs-on-a-schedule.md), [guide](guides/run-work-in-the-background.md#run-a-job-on-a-schedule)). Say `Schedule::always` only for what the module cannot do without. Its handler goes by the time in its payload, `ScheduledRun`, and not by the clock.
- A dead job is deleted `JOBS_DEAD_RETENTION_DAYS` (90) after it died, unless an admin retried or deleted it first ([Retention](#retention)). Of those that a schedule queued itself, only the newest is kept. Declare a kind `.never_swept()` only when its dead job is all that is left to finish what must be finished, as an erasure's is: each then waits for an admin however long that takes.
- What another system sends, a webhook, becomes a job ([ADR 0227](adr/0227-take-webhooks-from-other-systems.md), [guide](guides/take-webhooks-from-other-systems.md)). It is a `kernel::webhooks::IncomingWebhook` in `domain/src/webhooks.rs`, listed in the module's `WEBHOOKS`, and never a route of its own. Its feature is a constant beside it, which `FEATURES` does not list: the declaration brings it. Its function only reads the delivery, and returns a job that holds ids alone, or `Ok(None)` for news that the module does not need. The job asks the other system for what is current, at an address made from those ids, never one that the request named.

## Retention

Rows that pile up with use and stop being needed, such as tokens, sent messages and records of failures, are deleted after a retention period, never kept for good ([ADR 0039](adr/0039-delete-rows-past-their-retention-period.md)). Identity's tokens, the notifications outbox and dead jobs show how:

- **Count from a time the row already has:** when it expired, was settled or died. The period is a setting in whole days, that the module's wiring passes to its use cases: one of Bento's modules reads it in `platform::config` (`Env::days`), and one of a project's from its own settings (`host.settings("BILLING").or("RETENTION_DAYS", 30)?`).
- **A port method deletes a batch:** `async fn delete_settled(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>` deletes up to `limit` rows that stopped before `before`, the first first. In Postgres, select their ids `ORDER BY … LIMIT $2 FOR UPDATE SKIP LOCKED` in a common table expression, then `DELETE … USING` it, through `writer()`, so that instances that sweep at once never wait for each other. A sweep works for the deployment, so over a table of [tenants'](architecture.md#tenants) it says `self.db.across_tenants().writer()`, and the module lists the table as `looked_up_across`: without that, the tenants' rows would stay for good. Index the column it reads, concurrently, in a migration of its own. Add a check to the port's contract.
- **A use case that only the system runs** deletes one batch of `BATCH_SIZE` (1000) rows and returns how many, with no actor ([ADR 0033](adr/0033-who-authorizes.md)), as `jobs_application::DeleteOldDeadJobs` does. Test it on the in-memory adapters, with a clock that you move.
- **The `Sweeper` runs it** (`framework/src/retention.rs`), again while its batch is full, and logs how many rows it deleted, never what they held. In a module of a project's, the use case implements `kernel::Sweep`, whose answer is `SweptBatch::new(deleted, BATCH_SIZE)`, and the module's parts list it, `.sweep("invoice drafts", …)`: the log names the rows so. A batch that takes longer than a minute is stopped at the `.await` that it has reached, and logged as failed, as is one that panics; the next hour's tries again. One of Bento's is a field of the `Sweeper`, with a `drain` in `sweep`. End to end, `app.advance(by)` then `app.sweep()` ([testing](testing.md)).
- **`drain`, in the framework, takes a closure that returns `Result<T, (T, AppError)>`:** a failed batch hands back what it deleted before it failed beside the error, so the sweep still counts it. A use case that deletes its batch in one statement has nothing to hand back, and maps its error with `.map_err(|err| (0, err))`, as notifications and jobs do; identity's, which deletes from three stores in turn, hands back the counts of those it finished.

## Transactions and locks

Postgres runs each transaction at `READ COMMITTED`, its default, and no command starts where it does not ([ADR 0130](adr/0130-refuse-to-start-where-postgres-runs-transactions-at-another-isolation-level.md)). There, a statement sees what was committed before it began, not what is committed while it waits:

- **Take a lock first, then read what it protects in a later statement of the same transaction,** as identity's adapters do with `lock_user`. A statement that does both may read what was there before the wait.
- **Test it with a second transaction that holds the lock,** changes what is read, and commits while the adapter waits, as `a_reset_reads_its_link_once_it_holds_the_users_lock` does, in `modules/identity/infrastructure/tests/contract.rs`.
- **Count on no wait of more than 2 seconds.** After that, Postgres ends a statement that waits for a lock, with `canceling statement due to lock timeout`, and nothing of its transaction is kept ([ADR 0247](adr/0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md)). Where a statement may rightly wait for longer, such as one that saves that an email was sent, its transaction says for how long: `begin_with("BEGIN; SET LOCAL lock_timeout = '1min'")`. A test that holds the lock over `platform::testing::that_hardly_waits_for_locks` shows that it does, as `a_try_and_an_erasure_wait_for_as_long_as_they_say_themselves` does, in `modules/notifications/infrastructure/tests/postgres.rs`.
- **Put a read that nearly every request makes in a `platform::database::CommonRead`**, so that while somebody locks its table, one at a time waits for it, and not each. `platform::testing::is_a_common_read` tests one.
- **Put a write that other work hangs on in a `platform::database::SureWrites`**, one for each table, as the outbox and the job queue do. It tries again for 8 seconds, and so outlasts a migration, which waits 5 at most for its lock with every later statement behind it.

## Async and traits

- Ports are `#[async_trait]` traits with `Send + Sync` supertraits, held as `Arc<dyn Port>`. Native `async fn` in traits is not usable through `dyn` yet.
- Don't hold a lock across an `.await`.
- Use cases don't spawn tasks or sleep; that would pull tokio into the application layer.

## Logging

- Use `tracing` with structured fields: `tracing::info!(order.id = %id, "order placed")`. What it records goes to stdout, OpenTelemetry and Sentry, as the configuration says ([guide](guides/observability.md)). Never name a backend in code.
- Time work worth seeing in a trace with a span: `#[tracing::instrument(name = "orders.charge", skip_all, fields(order.id = %id))]`. Name it after what it does, and put ids in fields.
- Internal errors are logged once, at the edge, by `shared/web`. Don't log and rethrow. Work outside a request, such as a worker's, logs its own at `ERROR`, with an internal error's cause, or the error itself, as the error value, so that error trackers keep its type, and the whole error in `details`, whose `Debug` holds each cause's message and never a cause's `Debug` (#206): `tracing::error!(error = err.source().unwrap_or(&err), details = ?err, "…")`.
- A new event that whoever calls can cause as often as they like, such as a refusal, is logged once every 5 seconds at most for each reason, and its message says so. A metric says how many there were. Otherwise a flood fills the log ([ADR 0084](adr/0084-limit-requests-to-every-route.md), [ADR 0133](adr/0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md), [ADR 0137](adr/0137-log-refused-attempts-once-every-5-seconds-for-each-flow.md)). Some older events still log each time, such as `client credentials refused`.
- Metrics use OpenTelemetry's API, in adapters, `framework` and `server` only. Their attributes take few values, such as an outcome or a route: never an id, an email address or a path.
- Name a span, a metric or an attribute as OpenTelemetry's [semantic conventions](https://opentelemetry.io/docs/specs/semconv/) do, where one covers it. Otherwise start with what it belongs to, in lowercase, with dots: `jobs.try.duration`. The name is a promise from then on: it goes on [the list](product/observability-plan.md#stable-names), and changes only as [ADR 0110](adr/0110-promise-the-names-of-spans-metrics-and-attributes.md) says.
- Never log secrets or personal data. Types that hold one write their own `Debug` that redacts it: `Endpoint` (each database and cache URL in `DatabaseConfig`), `BuiltinAuthConfig`, `SentryConfig`, `MailTransport`, `MailApiConfig`, `EmailApiSettings`, `Password`, `SecretToken`, `SignInInput`. So do the types that hold an email, whose body may carry a link that verifies an address or resets a password: `EmailMessage`, `QueueEmailInput`, `Email` and `OutgoingEmail` leave the body out. Wire types that carry a password or token do not derive `Debug` at all. `AppError`'s `Debug` holds each cause's message, never a cause's own `Debug`, which for a database error quotes the row's values: log the `AppError`, `?err`, never `?` of its cause ([KI-18](product/known-issues.md)).

## Dependencies

- Every external crate is declared once, in `[workspace.dependencies]` of the root `Cargo.toml`, with a full version. Members write `name.workspace = true`.
- Check the layer rules before adding one; frameworks stay out of the inner layers, which use only the crates on `INNER_CRATES`, or on the project's own list ([the dependency rule](architecture.md#the-dependency-rule)).
- Prefer few, well-maintained crates.

## Comments and documentation

- Doc comments (`///`) on public items say what something is for and why, not how the code works line by line.
- Doc comments on GraphQL resolvers and wire types become schema descriptions: write them for API consumers.
- Update the docs in the same pull request as the change they describe.

## Git

- [Conventional Commits](https://www.conventionalcommits.org/): `feat(orders): add refunds`, `fix(users): trim names`, `docs: …`, `refactor`, `test`, `chore`, `ci`. The scope is a module or crate.
- Branches are named `<type>/<short-description>`, for example `feat/order-refunds`.
- One concern per pull request; keep them small.
