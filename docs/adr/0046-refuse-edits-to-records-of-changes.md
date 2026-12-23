# 0046. Refuse, in the database, to edit or remove a record of changes

- Status: accepted
- Date: 2026-12-08
- Amends [0041](0041-record-changes-to-who-may-do-what.md)
- Amended by [0105](0105-keep-the-servers-login-from-turning-off-the-refusal-with-a-migration-role.md): where a migration role owns the tables, the server's login cannot drop or disable the trigger, and only that role or a superuser can

## Context

[ADR 0041](0041-record-changes-to-who-may-do-what.md) keeps a record of each change to who may do what, for good, and nothing in the code updates or deletes one: no port has a method for it, and no job sweeps the tables. That is a promise of the code, not of the database. Anything that runs SQL with the server's login can still edit or remove a record: a bug in an adapter, an injected statement, or a script or console session with the application's credentials. ADR 0041 says so in its consequences: the records are not tamper-proof, and a project may deny its login `UPDATE` and `DELETE` on the tables. That works only where a second login owns the tables and runs the migrations, which the template does not set up.

On 2026-12-08 the maintainer asked for audit records that cannot be changed. Of three strengths, they chose the first:

- the database refuses every edit;
- the same, plus a keyed hash chain that a command verifies, so that an edit by someone who gets past the refusal is found;
- the same, plus a copy in write-once storage, such as S3 with Object Lock.

The other two each need something a project must run, a secret or a store. They can follow when a project needs them.

Ways to refuse:

- **Privileges.** `REVOKE UPDATE, DELETE, TRUNCATE` from the server's login does not hold, because that login owns the tables, which its migrations create, and an owner can grant itself back what was revoked. It holds only with a second login, as above.
- **A rule** (`CREATE RULE … DO INSTEAD NOTHING`). It hides the attempt: the statement succeeds and changes nothing, so nobody learns that something tried. It does not cover `TRUNCATE` either.
- **A row trigger.** It does not fire for `TRUNCATE`, nor for a statement that matches no row.
- **A statement trigger** that raises. It fires once for each `UPDATE`, `DELETE` or `TRUNCATE`, whatever the statement would match, and the statement fails. Like any trigger, it is skipped in a session that sets `session_replication_role` to `replica`, unless it is enabled `ALWAYS`. A superuser may set that, and the login of the template's Compose file and CI is one, as the postgres image makes its user.

## Decision

- **Each table of changes has a statement trigger** that refuses `UPDATE`, `DELETE` and `TRUNCATE` before they run, with the error "`<table>` is append-only: `<operation>` is refused (ADR 0046)". It fires even for a statement that would match no row, so an attempt fails loudly. It is enabled `ALWAYS`, so that `replica` mode does not skip it. Inserting is untouched.
- **Each module adds it in a migration of its own,** with a function in its own schema: `access.refuse_change_edits()` and `identity.refuse_change_edits()`, since each module keeps its schema to itself ([rule 4](../../AGENTS.md#rules)). A module that starts recording changes creates its table and the trigger in the same migration.
- **One check for every module.** `platform::testing::changes_refuse_edits(pool, table)` saves a record, tries each edit with and without a row to match, and again in `replica` mode when the test's login may set it, and finds the record as it was. Each module's `tests/postgres.rs` runs it on its own table. The in-memory adapters already have no way to edit a record.
- **What still gets past it.** DDL: the tables' owner, which is the server's login, or a superuser can drop or disable the trigger. And a superuser can change anything, the catalogs included, with no DDL: updating `pg_trigger` turns the trigger off. The server runs DDL only in its migrations, which are append-only and reviewed ([rule 10](../../AGENTS.md#rules)). The `change recorded` event in the logs stays the copy that the database's owner cannot edit ([ADR 0041](0041-record-changes-to-who-may-do-what.md)).
- **A project that must delete records,** after a period or for a person, as [ADR 0042](0042-erase-a-user-in-every-module.md) leaves to it, replaces the trigger in a migration of its own. A statement trigger cannot see which rows a `DELETE` would remove, so the project keeps one for `UPDATE` and `TRUNCATE`, and adds a row trigger on `DELETE` that refuses every row but those it may delete, such as rows older than its period, both enabled `ALWAYS`. Its eraser or retention job then deletes them, never the migration ([changing the schema](../../modules/AGENTS.md#change-the-database-schema), step 6). Which records may go is then part of the schema, and is reviewed like the rest of it.

## Consequences

- No bug, injected statement or script that uses the server's login can edit or remove a record of changes without DDL, unless that login is a superuser. `replica` mode, which bulk loads and replication tools set, does not skip the trigger, but a superuser can still edit the catalogs. The guarantee is whole only where the server's login is not a superuser; the template's Compose file and CI use one that is.
- Nothing in the template edited a record, so nothing else changes. While the previous release serves during a rollout, it inserts records as before. After a rollback the trigger stays, and that release edits no records either.
- Each migration locks its table while it creates the trigger and enables it `ALWAYS`, and `lock_timeout` bounds the wait.
- A project's tests or scripts that empty these tables, with `TRUNCATE` or `DELETE`, now fail. The template's tests each use a new database.
- ADR 0041's advice to deny the login `UPDATE` and `DELETE` still holds for a project that runs its migrations with a second login. The trigger works without one.
