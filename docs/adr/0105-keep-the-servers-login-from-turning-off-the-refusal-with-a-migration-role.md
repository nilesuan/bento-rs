# 0105. Keep the server's login from turning off the refusal to edit records of changes, with a migration role

- Status: accepted
- Date: 2026-12-23
- Amends [0046](0046-refuse-edits-to-records-of-changes.md)
- Related: [0041](0041-record-changes-to-who-may-do-what.md)

## Context

[ADR 0046](0046-refuse-edits-to-records-of-changes.md) puts a trigger on each table of changes, which refuses every `UPDATE`, `DELETE` and `TRUNCATE`, and names what still gets past it: "the tables' owner, which is the server's login, or a superuser can drop or disable the trigger". That describes one login that runs the migrations and serves, the only setup the template described, and the one its Compose file and CI use.

Since #149, build-and-deployment.md has the SQL for a second one, [two database roles](../product/build-and-deployment.md#two-database-roles): `bento migrate` connects as a role that owns the schemas, and the instances as another that may only read and write rows. The server's login then owns no table, so the records withstand more than ADR 0046 says. Whoever decides whether a second role is worth its setup needs to read that here too.

The template could set the second role up for every project, with grants in its migrations. But the roles are each project's own, names and passwords included, and a grant to a role that does not exist fails its migration, as it would in development and CI.

## Decision

- **With one login, as by default, ADR 0046 stands as written.** The server's login owns the tables, since it ran the migrations, and can drop or disable the trigger with DDL.
- **With two roles, the server's login cannot turn the refusal off.** The migration role owns the tables, the triggers and the functions they run. Postgres refuses the server's login when it tries to disable or drop a trigger, to replace its function, or to truncate a table. Of what ADR 0046 lists as getting past the trigger, the migration role and a superuser are left.
- **That holds while the server's login has no way around it.** As the section's SQL makes it, the login is no superuser, may not manage roles (`CREATEROLE`), owns nothing, the database included, and is a member of no other role, be it the migration role or a predefined one that reaches the server's files or programs, such as `pg_execute_server_program`. A project that changes any of that gives it a way. And the migration role's password is only where `migrate` runs, never in the instances' environment, which a shell in a running instance reads.
- **The template offers the second role, and does not set it up.** A project that wants its records to withstand its own server takes the steps in build-and-deployment.md.
- **The merged migrations' comments describe the default.** The seven that add a trigger say that the table's owner "is the server's login". They stay as merged ([rule 10](../../AGENTS.md#rules)).

## Consequences

- The threat model's THR-25 counts edits by the server's own login as what is left only where that login also runs the migrations, and false records that it adds in both cases.
- The server's login still adds records, as the server must, so with either setup it can add a false one. ADR 0046 leaves inserting alone, and the `change recorded` event in the logs is still the copy outside the database.
- The migration role may still replace the trigger in a migration, as ADR 0046 has a project do that must delete records. Where the instances' role lost `DELETE` on them, as the section offers, the project grants it back.
- No test covers the two roles: CI's login is a superuser. The section says when its SQL last ran, and what the instances' role was refused. A change to the trigger, or to who runs the migrations, repeats that run.
