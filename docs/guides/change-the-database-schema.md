# Change the database schema

A migration runs while the previous release is still serving. During a rollout, old and new instances share the database, and a rollback runs the previous release against the new schema. So every migration must do two things:

- **leave the running release working.** It adds what the new code needs, and removes nothing that the old code still uses. Removing comes in a later release.
- **never make the running release wait.** A statement that waits for a lock makes every later query on that table wait behind it, so even a migration that would take a millisecond can stop the service.

This guide gives the rules, the steps for common changes, and how to release them. `cargo xtask migrations` checks the rules, and so does CI.

## How migrations run

- Each module's migrations are SQL files in `modules/<module>/infrastructure/migrations/`, named `<UTC timestamp>_<description>.sql`. Start one with `cargo xtask new-migration <module> <description>`, such as `cargo xtask new-migration users add_phone`: it names the file, and starts it with the timeout of [rule 2](#the-rules), for you to fill in. A module changes only its own schema ([AGENTS.md](../../AGENTS.md), rule 4). It names every table `<module>.<table>`, and everything else it creates `<module>.<name>`, such as a function, a type, a sequence or a view: without a schema, Postgres puts it in `public` by default, which every module on the database shares. The body of a function, a procedure or a `DO` block names no other module's schema ([ADR 0088](../adr/0088-keep-what-a-migration-creates-in-its-modules-schema.md)).
- They are embedded in the binary. Each module keeps its history in `<module>._sqlx_migrations`.
- They run with `bento migrate`, or at each start while `DATABASE_RUN_MIGRATIONS=true`, the default: those of Bento's own modules first, then those of the project's, in the order that [`server/src/lib.rs`](../../server/src/lib.rs) lists the modules.
- `bento migrations` lists each module's, oldest first, a line each: the module, the version, where it stands and what it does, with a tab between them. It only reads, whatever `DATABASE_RUN_MIGRATIONS` says, and waits for no lock, so while another process migrates, it shows what that one has committed so far. It needs what `migrate` does: the database URLs, for a role that may read each module's history. A migration is:
  - `applied`;
  - `pending`: `bento migrate` would apply it;
  - `changed`: it was edited after it ran;
  - `not in this build`: another build applied it, as the release before an upgrade finds it;
  - `failed`: its history row says so. sqlx never writes such a row, so someone did by hand.

  `bento migrate` refuses the last three. So `bento migrations` then exits with status 1, once it has listed them all, and a deployment can ask before it migrates. The list is alone on standard output: the log goes to standard error.
- Processes that migrate a database at once take turns. Each tries an advisory lock of the server's own, `MIGRATION_LOCK` in [`platform::database`](../../shared/platform/src/database.rs), every 100 ms until it is free, and logs "another process is migrating this database; waiting for it to finish" once each time it waits. Where its session sets `lock_timeout` or `statement_timeout`, it gives up once the smaller has passed, as a statement that waited for the lock would. It never waits within a statement, which would keep a snapshot that an index built `CONCURRENTLY` waits to end, so it cannot deadlock with a process that builds one ([KI-26](../product/known-issues.md#ki-26-migrating-in-more-than-one-process-at-once)). While it holds the lock, it applies a module's migrations, under sqlx's own lock too.
- Each migration runs in a transaction, together with its history row, so it applies whole or not at all.
- A migration whose first line is `-- no-transaction` runs without one. sqlx sends a migration to Postgres as one message, and Postgres runs the statements of one message in a transaction all the same. So such a migration holds exactly one statement. Otherwise `CREATE INDEX CONCURRENTLY` fails with "cannot run inside a transaction block". `cargo xtask new-migration <module> <description> --no-transaction` starts one.
- A merged migration never changes, and is never renamed or deleted, unless its [whole module goes](#common-changes) ([ADR 0126](../adr/0126-a-modules-migrations-go-with-the-module.md)). A server whose database ran the old version refuses to start, and one whose database did not runs the new version. There are no down migrations.
- A migration is merged once it is on `main`, which releases are built from ([ADR 0027](../adr/0027-merged-means-on-the-default-branch.md)). Until then, its pull request, or one stacked on it, may still change it. A database that ran the earlier version refuses the new one: drop that module's schema, and migrate again.
- Every table's primary key is made of UUIDs ([ADR 0028](../adr/0028-uuid-primary-keys.md)): `id UUID PRIMARY KEY`, a version 7 UUID; or, for a table that links two others, the pair of their ids. Only built-in roles and policies and identity provider users ([ADR 0015](../adr/0015-identity-providers.md)) get derived version 8 IDs. What callers look a row up by, a name or a hash, is a `NOT NULL UNIQUE` column beside the key.

## The rules

1. **Expand, then contract.** A release adds tables, nullable columns, columns with a constant default, indexes and constraints. Dropping, renaming or retyping what the previous release uses waits for a later release: one after the release that stopped using it runs everywhere.
2. **Lock with a timeout.** A migration that changes an existing table, or adds a foreign key that references one, starts with `SET LOCAL lock_timeout = '5s';`. A foreign key locks the table it references against writes until the migration ends, even when the table that holds the key is new. The timeout bounds the wait; it does not prevent it. While the migration waits for its lock, queries that arrive behind it wait too, and the server's fail once they have waited 2 seconds ([ADR 0247](../adr/0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md)). If the lock is not free in time, the migration fails and rolls back, and the queries go on. Run it again later. The timeout bounds each wait for a lock, not the work that follows: each lock is kept until the migration ends, so a migration that changes a second existing table keeps the first locked while it waits for the second, and while it works on it, such as a `VALIDATE CONSTRAINT` that reads every row. So queries on the first can wait for longer than the timeout. Change each existing table in a migration of its own ([ADR 0119](../adr/0119-lock-one-existing-table-against-reads-in-each-migration.md)), and validate a constraint in a migration of its own (rule 4). Where one migration has to lock a second table against writes only, as a new column's foreign key does, keep it to that. Pick a timeout that the service can stall for: 5 seconds is Bento's choice, and a busy service may want less. With less than 2 seconds, that wait fails no query. Use `SET LOCAL`: a plain `SET` would outlast the migration, and hold for those that run after it. The value must be above zero: `0`, `DEFAULT` or a `RESET lock_timeout` turns the timeout off. A migration that only builds or drops an index `CONCURRENTLY` is the exception: it holds one statement, under `-- no-transaction`, and needs no timeout (rule 3).
3. **Index concurrently.** On an existing table, use `CREATE INDEX CONCURRENTLY`, without `IF NOT EXISTS`. Put it alone in a migration whose first line is `-- no-transaction`. Reads and writes go on while it builds, so it needs no lock timeout. Drop an index the same way: `DROP INDEX CONCURRENTLY`.
4. **Validate constraints later.** Add a `CHECK` or a foreign key to an existing table `NOT VALID`, which skips the old rows, and `VALIDATE CONSTRAINT` in a later migration, which checks them without blocking writes. For a unique constraint, build the index concurrently, then `ADD CONSTRAINT … UNIQUE USING INDEX`. `NOT VALID` still checks every new write, and a unique index checks writes while it builds. So the release that runs, and the one a rollback would return to, must already write only rows that pass. If they do not, ship that code first, in a release of its own, and fix the old rows that break the rule before you validate.
5. **Fill rows in batches, outside migrations.** An `UPDATE` or `DELETE` in a migration locks every row it touches until the migration ends. Change many rows from a [job](run-work-in-the-background.md) or a command, in batches. A migration may change a few rows.
6. **Avoid table rewrites.** Each of these rewrites the whole table while it blocks every query on it:
   - adding a column whose default is computed per row, such as `gen_random_uuid()` or `clock_timestamp()`;
   - an identity or serial column, or a stored generated column;
   - most type changes.

   A constant default, `now()` included, costs nothing.

## Common changes

Each step is a release, deployed everywhere before the next one starts.

**Add a table, a nullable column or an index.** One release. A table that the same migration creates needs no lock timeout and no `CONCURRENTLY`, unless it has a foreign key to an existing table. For an existing table, `20270101120000_add_phone.sql`:

```sql
SET LOCAL lock_timeout = '5s';

ALTER TABLE users.users ADD COLUMN phone TEXT;
```

and its index, in a migration of its own, `20270101120100_index_phone.sql`:

```sql
-- no-transaction
-- Sign-in looks users up by phone.
CREATE INDEX CONCURRENTLY users_phone_idx ON users.users (phone);
```

`-- no-transaction` works only as the file's very first line: a comment above it would turn it off.

The example keeps a phone number readable, to be short. What you keep about people is better encrypted, as their addresses are: then the column is a `BYTEA`, and a phone number is looked for by [a fingerprint](encrypt-sensitive-data.md#find-a-row-by-an-encrypted-value) in a column beside it.

**Add a required column with a constant default.** One release: `ADD COLUMN locale TEXT NOT NULL DEFAULT 'en'`. The old rows read the default, and the old release's inserts get it.

**Add a required column whose value comes from each row:**
1. Add it nullable, with code that always sets it.
2. Add `CONSTRAINT users_phone_not_null CHECK (phone IS NOT NULL) NOT VALID`, and fill the old rows from a job.
3. Once they are filled, `VALIDATE CONSTRAINT users_phone_not_null`. Then `SET NOT NULL`, which trusts the valid constraint instead of reading every row, under `-- safe: users_phone_not_null is valid`. Then drop the constraint, under `-- safe: SET NOT NULL replaced users_phone_not_null`.

**Add a foreign key or a check:**
1. Unless the running release already writes only rows that pass, ship code that does. The constraint rejects its writes from the moment it is added, `NOT VALID` or not.
2. Fix the old rows that break it, from a job.
3. One release, two migrations: `ADD CONSTRAINT … NOT VALID`, then `VALIDATE CONSTRAINT …`.

A foreign key joins tables of the same module only.

**Add a unique constraint:**
1. Unless the running release already never writes a duplicate, ship code that does not.
2. Remove the duplicates: the index build fails while any exist, and refuses duplicate writes while it builds.
3. One release, two migrations:
   - `CREATE UNIQUE INDEX CONCURRENTLY users_phone_key ON users.users (phone)`, alone, with `-- no-transaction`;
   - `ALTER TABLE users.users ADD CONSTRAINT users_phone_key UNIQUE USING INDEX users_phone_key`.

**Rename a column, or change its type.** Never in place:
1. Add the new column, with code that writes both columns and reads the old one.
2. Fill the new column from a job, in batches. Each batch is one `UPDATE` that computes the new value from the old one in the same row, and only where the new column is still empty: `UPDATE orders.orders SET state = status WHERE id = ANY($1) AND state IS NULL`. A value that is [encrypted](encrypt-sensitive-data.md#3-encrypt-a-column-of-your-module), such as a user's name, is computed in code, with the row locked. A value that the job read earlier and wrote later could overwrite a request's newer one.
3. Once a query finds no row left to fill, ship code that reads the new column and still writes both. Not before: a row that the job has not reached would read as empty.
4. Ship code that stops using the old column, as for a drop below.
5. Drop the old column.

**Drop a column or a table:**
1. Ship code that no longer reads it, and still writes it.
2. Once no instance of a release that reads it runs, ship code that stops writing it. If the column is `NOT NULL` without a default, this release's migration first drops the `NOT NULL`, since the new code's inserts leave it out. The release before still writes it, and no longer reads it, so a row without it breaks neither.
3. Drop it, saying which release stopped using it: `-- safe: 0.4.0 stopped using users.legacy_name`.

**Remove a module**, over several releases:
1. First ship a release that marks its routes and GraphQL fields as deprecated, and keep them for as long as [ADR 0037](../adr/0037-what-the-api-promises-its-clients.md) says. If a module that stays asks this one through a bridge, ship a release in which it no longer does. If this one queues jobs, [let them run out](run-work-in-the-background.md#kinds-that-only-some-releases-know). Then turn it off ([Switches](../architecture.md#switches)), for a while with no code gone: nobody can use it, its jobs still run and deleted users are still erased from it, and turning it on again brings it back as it was.
2. Delete the whole of `modules/<module>/`, its migrations included, with what the root `Cargo.toml` and `server` hold of it, as the [guide to a new project](new-project.md#3-keep-or-drop-the-example-modules) does for `orders`. While anything of the folder stays, the check refuses that a merged migration goes. Do not list its built-in policies as retired yet: the first start would delete them, and the release before needs them. Until they are listed, each start warns about them.
3. So its policies and its schema stay in the database, and the release before still works, during the rollout and after a rollback. But the new release's workers no longer erase what the module holds of a deleted user. If you roll back and keep the module, delete that by hand. Those workers log the id of each such user, with `a deleted user's data is erased in every module`, so keep their log until you will not roll back. Without it, take the users deleted since the rollout began, which `GET /api/v1/audit/changes` lists as `users:DeleteUser`: that misses one deleted before, whose erasure had not ended.
4. Once no instance runs a release that has the module, and you will not roll back to one, list its policies in `Bento::retired_policies`, in `server/src/lib.rs`, in the next release ([ADR 0032](../adr/0032-retire-built-ins-by-name.md)), and correct or delete the policies of admins that name its actions, which each start warns about too. Then delete by hand what the module holds, which until then includes what it has of deleted users: first what it keeps elsewhere, such as the uploads of `files`, then its schema, on its writer, as the role that migrates: `DROP SCHEMA <module> CASCADE;`. That takes its [records of changes](../adr/0046-refuse-edits-to-records-of-changes.md) along, which the API has not listed since step 2, so export those you must keep, and make a restore point first.

**Delete what one of Bento's own modules holds,** such as `files`. The module stays in the program, so its code and its built-in policies do too, and only its data goes. First turn it off in every process of the deployment, and let its jobs run out, as in step 1. Then delete what it keeps elsewhere, such as the uploads, drop its schema, as in step 4, and restart every process: from then on, it counts as a module that never ran, and needs none of its settings. Turned on again, it starts empty.

Give no other module the name of one that is gone while a database holds the schema: `bento migrate`, and a server that migrates as it starts, would find a history there that their own module lacks, and stop. Once a release has held the module, never do: a database can come from any earlier release.

**Rename a module.** Its schema has its name, so this removes one module and adds another, which starts empty, with migrations that name its own schema. Do that only while the module holds nothing that anyone needs. After that, keep its name. The steps of a column's rename, above, do not move a module's data: neither module may read the other's tables, and writing to both is [not one transaction](../architecture.md#talking-to-another-module). The name is also in the module's error codes, actions and resource names, which clients and admins' policies use.

## Releasing

In production, run `bento migrate` as its own step before the rollout, and run every instance with `DATABASE_RUN_MIGRATIONS=false`. A process that starts to migrate while the step runs waits its turn. A process of a release from before #152, such as 0.1.0, does not: it waits for sqlx's lock within a statement, and can deadlock with a process that builds an index `CONCURRENTLY` ([KI-26](../product/known-issues.md#ki-26-migrating-in-more-than-one-process-at-once)). So in the rollout from such a release, run the step alone: until it ends, start no other process that migrates, of either release. The steps are in [build and deployment](../product/build-and-deployment.md#deployment-procedure) and the [runbook](../product/runbook.md) (RB-01). A separate step has three advantages over migrating at each start:
- a slow migration does not hold up an instance's start, or fail its health check;
- a failure is one failed step, while the old release keeps serving, rather than instances that restart over and over;
- the step can connect as a database role that may change the schema, and the instances as one that may only read and write the tables ([the grants](../product/build-and-deployment.md#two-database-roles)).

Migrating at each start suits development, and a single instance.

The order is always: migrate, then roll out. The old release keeps serving on the new schema until the rollout ends. A contract step, such as a drop or a rename's last step, goes in a release of its own. That release ships after the release whose code stopped needing the old shape runs everywhere.

To roll back, run the previous release with `DATABASE_RUN_MIGRATIONS=false`: the schema only grew, so it still works. With `true`, it stops as it starts, since the history holds migrations that it does not have. Never undo a migration by hand. Fix forward with a new one.

## When a migration fails

`bento migrate` exits with status 1, and the error names the module and the migration. The migrations before it stay applied.

- **"waited …, the session's lock_timeout, for another process to finish migrating this database".** Another process held the migrations' lock for longer than the session's `lock_timeout` or `statement_timeout`, and this one applied nothing to that module. The error names the session that holds the lock, by its `pid`, as [RB-01](../product/runbook.md#rb-01-deploy-a-new-version-and-apply-migrations)'s query does. Run `migrate` again once that process has finished.
- **"canceling statement due to lock timeout".** A long transaction held the table. The migration rolled back, and nothing changed. The server's own statements that waited behind it for 2 seconds say the same in its log. To see which transactions are open longest, run `SELECT pid, now() - xact_start AS open_for, state, left(query, 80) FROM pg_stat_activity WHERE xact_start IS NOT NULL ORDER BY xact_start LIMIT 5;`. Run it as a superuser, or as a member of `pg_read_all_stats`: any other role sees when its own transactions began, but no other login's, such as a backup's or, with [two database roles](../product/build-and-deployment.md#two-database-roles), the instances'. Then run `migrate` again.
- **A `CREATE INDEX CONCURRENTLY` failed.** It leaves an invalid index behind, which Postgres updates but never uses. Drop that index, and only that one:
  1. Read the index's name in the failed migration's SQL, and connect to its module's writer with the URL that `migrate` uses, whose role owns the index: `<MODULE>_DATABASE_URL` if the module has a database of its own, otherwise `DATABASE_URL`.
  2. Check that it is invalid: `SELECT indisvalid FROM pg_index WHERE indexrelid = '<module>.<index>'::regclass;` shows `f`. Another invalid index belongs to something else: leave it.
  3. Check that nothing else is building it: no other `migrate` runs, and `SELECT pid, query FROM pg_stat_activity WHERE query ILIKE '%<index>%';` shows only your own query.
  4. `DROP INDEX CONCURRENTLY <module>.<index>;`, then run `migrate` again.

  This is why such a migration leaves out `IF NOT EXISTS`: with it, the next run would skip the invalid index and succeed.
- **"relation … already exists" from a `-- no-transaction` migration.** sqlx runs such a migration's statement, then writes its history row, with no transaction around the two. A stop between them leaves a valid index, and a migration that counts as not applied. Check it on the module's writer, as above: `SELECT version FROM <module>._sqlx_migrations WHERE version = <the migration's timestamp>;` returns no row, and the index is the one the migration names. Then `DROP INDEX CONCURRENTLY <module>.<index>;` for that index only, and run `migrate` again.
- **Anything else.** The old release keeps serving. A migration that no database has applied may still be corrected. Once any database has applied it, add a new one.

## The check

`cargo xtask migrations` finds the migrations that your branch adds or changes, compared with where it left `origin/main` (`--base <branch>` if releases are built from another). It counts uncommitted files. CI compares a pull request with where it left the default branch too, even when the pull request is stacked on another, so the migrations of the pull requests below it count as new, unless one has reached the default branch since: then it is merged, and a copy that differs is an edit. It fails on any change to a merged migration, unless its whole module goes, which it notes, and on any new migration that breaks the rules above:
- a lock on an existing table with no finite `SET LOCAL lock_timeout` in effect, the lock that a foreign key takes on the table it references included: `0`, `DEFAULT` and `RESET` turn the timeout off;
- a second existing table locked against reads while the first stays locked: by most actions of `ALTER TABLE`, by `DROP TABLE` or `TRUNCATE`, or by a change to a rule, a policy or a trigger, but not by a foreign key, `VALIDATE CONSTRAINT`, or creating, enabling or disabling a trigger, which block writes at most;
- a plain `SET lock_timeout`, which outlasts the migration, with or without `-- no-transaction`;
- an index built or dropped without `CONCURRENTLY`, `CONCURRENTLY` in a transaction, or `IF NOT EXISTS` with it;
- a `-- no-transaction` migration with more than one statement;
- a drop, rename, type change, `SET NOT NULL`, dropped default or dropped constraint on an existing table, or a `TRUNCATE` of one, whichever of its tables it is;
- a drop of anything else but an index, such as a function, a type, a view or a trigger;
- a constraint added without `NOT VALID`, validated in the migration that added it under any name, or a `PRIMARY KEY USING INDEX`, whose columns must be `NOT NULL` already;
- a constraint that builds its index while it blocks an existing table's writes: `UNIQUE` or `PRIMARY KEY` without `USING INDEX`, a new column's included, and any `EXCLUDE`;
- an `UPDATE` or `DELETE` of an existing table, inside a `WITH` statement too;
- a `NOT NULL` column added without a default, or with `DEFAULT NULL`;
- a column that rewrites the table, or is checked against every row;
- `SET SCHEMA`, `SET TABLESPACE`, `SET LOGGED`, `SET UNLOGGED` or `SET WITHOUT …` on an existing table;
- a table, function, procedure, type, domain, sequence or view outside the module's schema, but a temporary table, sequence or view;
- a name in another module's schema, in a statement or in the body of a function, a procedure or a `DO` block;
- a new table whose primary key is not made of UUIDs, or that has none;
- a `-- safe:` comment (below) that gives no reason.

`cargo xtask migrations --all` checks every migration against the rules, without git. CI runs the check in its Migrations job, and a test in `xtask/tests/migrations.rs` runs it on every migration. A merged migration that breaks a rule newer than it is cannot change: `EXCEPTIONS`, in `xtask/src/migrations.rs`, names it, the finding and the reason, and both leave that finding out. A project that takes the checks as a package has no such list yet ([ADR 0200](../adr/0200-give-a-project-the-checks-as-a-package.md)).

In a project that takes Bento as packages, Bento's own migrations come with them, and the check never reads those: they were checked here. With a base, it compares instead the Bento in `Cargo.lock` with the one that the branch left there, and fails where the branch goes back to an older release, or to one that a single deploy cannot take the program to, as the [upgrade guide](../../framework/UPGRADE.md) of that release says. It names the release to go to first ([ADR 0203](../adr/0203-show-a-project-what-an-upgrade-asks.md)).

After its result, `--all` lists each constraint that a migration added to a table `NOT VALID` and that no later one validates, with the statement that validates it. It fails nothing, since the old rows that break the constraint may still have to be fixed (rule 4). CI runs `--all` on each push to `main`, so the Migrations job there shows what still waits. A constraint that its migration gave no name is listed by the one that Postgres gives it, such as `users_phone_check`, worked out from the SQL: `\d users.users` shows the real one. The list comes from the migrations' own `CREATE TABLE`, `ALTER TABLE` and `DROP TABLE` statements, not from what a `DO` block does, a `CASCADE` drops elsewhere, or a later change to a table does to its partitions. To ask a database instead: `SELECT conrelid::regclass, conname FROM pg_constraint WHERE NOT convalidated;`.

A statement that breaks a rule may still be safe: a drop after the release that stopped using the column, an `UPDATE` of a table that holds a few rows. Someone who has checked that writes why, in a comment above the statement, and the check accepts it:

```sql
SET LOCAL lock_timeout = '5s';

-- safe: 0.4.0 stopped using users.legacy_name, and runs everywhere.
ALTER TABLE users.users DROP COLUMN legacy_name;
```

A lock on a second existing table takes a comment of its own, such as `-- safe to wait: users.users holds a few rows`, since the reason for a drop says nothing of the queries that wait for the first table.

Reviewers read these reasons. Some rules take no reason, because following them always costs little: the lock timeout, a single statement without a transaction, `CONCURRENTLY` outside a transaction, `VALIDATE` in its own migration, and the module's own schema.

The check reads statements, not data. It knows the table that each changes, not what else Postgres locks for it, such as the other table of a foreign key that is dropped. In the body of a function, a procedure or a `DO` block, it reads only the names, for another module's schema: not what the body does, nor a name in a string or built at run time. It does not know how large a table is. It accepts any reason as written, without checking it, and it cannot tell whether the running release writes rows that a new constraint accepts. Review still decides whether a migration is safe to run.

A test tries some of what the check cannot tell: it migrates while the last release serves, has people ask both releases, and goes back and forward again ([the upgrade from the last release](../testing.md#the-upgrade-from-the-last-release)). In this repository, a pull request that changes a migration runs it. It asks what Bento's own API serves, with a few hundred rows: how long a lock lasts on a large table stays for review, and so does a column that no request of the test reads. A copy of Bento has the test too, and starts with it from its own last release; a project that takes Bento as packages has the check alone.
