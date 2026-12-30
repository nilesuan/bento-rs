# 0119. Lock one existing table against reads in each migration

- Status: accepted
- Date: 2026-12-23
- Amended by [0200](0200-give-a-project-the-checks-as-a-package.md): `EXCEPTIONS` holds Bento's own migrations alone, for now, so a project that takes the checks as a package cannot add one of its own

## Context

A migration runs while the previous release serves, so one that changes an existing table sets a lock timeout first, 5 seconds in the template, which bounds how long the queries behind it wait ([the guide](../guides/change-the-database-schema.md#the-rules), rule 2). The timeout bounds each wait for a lock. A migration keeps every lock until it ends, so one that changes two tables keeps the first locked while it waits for the second, and queries on the first can wait for both.

Most of what changes a table takes an `ACCESS EXCLUSIVE` lock, the only one that blocks a `SELECT`. On Postgres 18.7, on 2026-12-23, a transaction had each of two tables open, and a migration with a timeout of 5 s altered the first, then the second. A `SELECT` on the first waited 9.6 s, against 4.6 s when the migration altered that table alone.

The guide said so, and left it to review. The review of the migrations that #135 asked for found one that does it (its M-3): `20261205234439_record_which_revision_wrote_a_built_in.sql` adds a column to `access.policies`, then to `access.roles`, and every authorization reads both. It was accepted, since it is merged, and only a database made before 0.1.0 could run it while an older build serves. #151 asked for a rule. The alternatives were:

- leaving it to review, which found this one after it had merged;
- counting the locks that block only writes too, such as a foreign key's on the table that it references. That would refuse a new table that links two existing ones, which the template's `create_groups` makes, for a wait that holds back no read. Counting them only once a table is locked against reads would refuse a new column with its foreign key, `NOT VALID`, a usual change.

## Decision

- **A migration takes `ACCESS EXCLUSIVE` on one existing table.** `cargo xtask migrations` refuses each further one: `` this locks `access.roles` while `access.policies` (line 12) stays locked until the migration commits, so queries on it can wait out both lock timeouts. Change each table in a migration of its own, each with `SET LOCAL lock_timeout = '5s';`. `` A `-- safe to wait: <reason>` comment above the statement lets it pass, as when the first table holds a few rows that few requests read. A `-- safe:` comment does not: a drop needs one of its own, which says nothing of the wait, and the reason to wait says nothing of the drop. The same table may be changed twice, under a new name too, and a table that the migration creates does not count.
- **What counts is what takes that lock**: `DROP TABLE` and `TRUNCATE`; creating, altering or dropping a rule or a policy; altering or dropping a trigger; and every action of `ALTER TABLE` but `ADD FOREIGN KEY`, `VALIDATE CONSTRAINT`, `ENABLE` and `DISABLE TRIGGER`, `ATTACH PARTITION`, `CLUSTER ON`, `SET WITHOUT CLUSTER`, a column's `SET STATISTICS`, and `SET` or `RESET` of storage parameters or of a column's options, for which Postgres takes a weaker one. On Postgres 18.7, `pg_locks` showed it for each form.
- **`CREATE POLICY`, and `ALTER` of a policy, a trigger or a rule, need a lock timeout, and name their table in the module's schema**, as dropping one does since [ADR 0088](0088-keep-what-a-migration-creates-in-its-modules-schema.md): they take the same lock, and the check asked nothing of them.
- **A merged migration that breaks a rule is listed.** It cannot change, nor take a comment, since sqlx compares its checksum. `EXCEPTIONS`, beside the rules in `xtask/src/migrations.rs`, names such a migration, how the finding starts, and why it may stay. `--all`, and the test that runs the check on every migration, leave out that finding, and no other. The check of new migrations does not read the list, so listing one there does not let it in. A test fails on an entry that matches no finding.

## Consequences

- Changing two existing tables takes two migrations. Each applies on its own, so the second may fail after the first has applied: `bento migrate` says which, and running it again goes on from there.
- The check reads the table that a statement changes, not what else Postgres locks for it: the other table of a foreign key, when the key or its table is dropped; a partition's parent, in `CREATE TABLE … PARTITION OF`, or the table attached, in `ATTACH PARTITION`; and the table of an index or a trigger that `DROP INDEX` or `DROP FUNCTION … CASCADE` drops. Nor does it read `LOCK TABLE`, `CLUSTER` and `REFRESH MATERIALIZED VIEW`, or what a `DO` block does. Those stay with review.
- A second table that is locked only against writes passes, though queries on the first wait for that lock too, and for what runs under it, such as the scan of a `VALIDATE CONSTRAINT`. The guide says to lock that table first, or in a migration of its own, and review checks it.
- A project that takes the check runs `cargo xtask migrations --all` first, and lists in `EXCEPTIONS` each merged migration that it names, whichever rule it breaks.
