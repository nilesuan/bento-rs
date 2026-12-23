# The shared crates

These instructions add to [the root's AGENTS.md](../AGENTS.md), whose rules apply here too. Every module uses these crates, so a change to one can affect them all: run the whole workspace's tests.

- **`kernel`** holds what every module needs, with no I/O, framework or async runtime (rule 2):
  - `Actor`, `AppError`, `Clock`, pages, and `kernel::urn`. `AppError` writes its own `Debug`, which the logs print: its kind, code, message and wait, and each cause's message, never a cause's `Debug`, which for a database error quotes the row's values ([KI-18](../docs/product/known-issues.md));
  - `Timestamp` and `TimeDelta`, a time in UTC and a span of time, which write and read the text that chrono's types did ([ADR 0058](../docs/adr/0058-hold-times-in-the-kernels-own-types.md));
  - `Change`: the record of a change, which access and identity save with each change to who may do what ([ADR 0041](../docs/adr/0041-record-changes-to-who-may-do-what.md)), and other modules with each admin action ([ADR 0049](../docs/adr/0049-record-every-admin-action.md)) and each change someone makes to another user's data ([ADR 0054](../docs/adr/0054-record-what-someone-does-to-another-users-data.md)); `kernel::testing::TracedChanges` catches the events that log them, for tests;
  - the ports `Authorizer`, `FeatureFlags` and `Jobs`; `UserEraser`, which each module with users' data implements; and `ChangeRecords`, which each module that records changes implements, for the audit module's one list, merged with `PageRequest::merge` ([ADR 0047](../docs/adr/0047-one-list-of-every-modules-changes.md)).

  Each of those ports has a fake in `kernel::testing` (`FakeAuthorizer`, `FakeFeatures`, `FakeJobs`, `FakeUserEraser`, `FakeChangeRecords`) for use-case tests: change the fake with the port. What only two modules share is a contract and a bridge instead (rule 3).

  `kernel::testing::TracedErrors` catches the `ERROR` events that a test's thread logs, each with its error values' chains, so that a test can check what an error tracker gets: a worker's error, logged with its cause as the value ([the observability guide](../docs/guides/observability.md#record-your-own)).
- **`platform`** holds what touches the outside world: configuration, telemetry, databases and caches.
  - A new setting is a field of `Config`, read once at startup. Give it a line and its default in `.env.example`, and a row in the [configuration table](../docs/architecture.md#configuration).
  - A setting that holds a secret shows `<redacted>` in `Debug` (rule 14).
  - A URL that may hold a password must not send it in clear to another machine, any host but `localhost` and loopback addresses: `Config` refuses it, as `refuse_password_in_clear` does for `MAIL_SMTP_URL` and `JOBS_RABBITMQ_URL`; or, where its client could not use TLS with a private certificate authority, as the cache's cannot, `Config::sent_in_clear` lists it, and each start but `migrate` warns of it.
  - Only `platform::telemetry` knows the vendors, OpenTelemetry and Sentry.
  - `platform::telemetry` holds the AWS SDK's crates at `DEBUG`, whatever `RUST_LOG` says: at `TRACE`, they log each request whole, emails and jobs included ([ADR 0050](../docs/adr/0050-hold-the-aws-sdk-at-debug.md)).
  - `platform::database::PgTimestamp` binds and reads a `Timestamp` in a `timestamptz` column. It reads a stored time that chrono held past the years ±9999 as `Timestamp::MIN` or `Timestamp::MAX`. Over the simple query protocol (`sqlx::raw_sql`), Postgres sends text, with `BC` for a year before 1 and five digits for one past 9999, and it refuses those, as chrono did: read such a time with a prepared query ([ADR 0058](../docs/adr/0058-hold-times-in-the-kernels-own-types.md)).
  - `platform::database::migrate` lets processes that migrate a database at once take turns, with `MIGRATION_LOCK`, which it tries every 100 ms with `pg_try_advisory_lock`, until it is free or, where the session sets `lock_timeout` or `statement_timeout`, until the smaller has passed: then it fails with `MigrationError::LockTimeout`, which names the session that holds the lock. Never make it wait for a lock within a statement, as sqlx's `pg_advisory_lock` does: the statement keeps a snapshot, which `CREATE INDEX CONCURRENTLY` waits to end, and the two deadlock ([KI-26](../docs/product/known-issues.md#ki-26-migrating-in-more-than-one-process-at-once)). It runs each migrator on the connection that holds the lock, and closes that connection on an error, since sqlx keeps its own lock then. Await it rather than spawn it: the compiler cannot show that its future is `Send`.
  - `Database::reader()` answers the writer within `platform::database::reading_from_writer`, which `server` runs a signed-in caller's requests in for a window after they write, kept by `ReadYourWrites` ([ADR 0087](../docs/adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)). It holds in the task alone: a read in a task that a request spawns goes to the replica.
  - `platform::database::record_change` and `list_changes` save and read a module's records of changes, in its own `<module>.changes` table. The migration that creates the table gives it the trigger that refuses `UPDATE`, `DELETE` and `TRUNCATE`, and the module's `tests/postgres.rs` runs `platform::testing::changes_refuse_edits` on it ([ADR 0046](../docs/adr/0046-refuse-edits-to-records-of-changes.md)).
- **`web`** holds what every module's API shares (rules 8 and 9):
  - the extractors `Json`, `Path`, `Query` and `Bytes`;
  - problem details, and GraphQL's errors;
  - `graphql_int`, which sends a wider number as GraphQL's 32-bit `Int`, or a field error when it does not fit, and `NullableIntObject` and `NullableIntConnection`, which then make the object that holds it `null`, alone or in a page, with `NullableIntPropagation` on the schema;
  - `CurrentActor`, and `CurrentUser`, which rejects a caller who is not a user (401 anonymous, 403 service account) before the handler runs, so a handler that reads a large body refuses an unauthenticated upload before reading it;
  - `DateTime`, the GraphQL scalar of a `Timestamp`, which writes `+00:00` where REST writes `Z`;
  - `PageDto` and GraphQL connections;
  - `ChangeDto` and `ChangeQuery`, a record of a change and the filters of its list;
  - their OpenAPI schemas, `DateTime`'s and the `Problem`'s, and `ApiConventions`, which gives every REST operation the optional bearer scheme and its `default` problem response ([ADR 0078](../docs/adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md));
  - the `Costly` guard.
