# 0105. Keep the server's login from turning off the refusal to edit records of changes, with a migration role

- Status: accepted
- Date: 2026-12-23
- Amends [0046](0046-refuse-edits-to-records-of-changes.md)
- Related: [0041](0041-record-changes-to-who-may-do-what.md)
- Amended by [0220](0220-keep-each-tenants-rows-apart.md): once tenants are on, a server whose login owns the tables does not start

## Context

[ADR 0046](0046-refuse-edits-to-records-of-changes.md) puts a trigger on each table of changes, which refuses every `UPDATE`, `DELETE` and `TRUNCATE`, and names what still gets past it: "the tables' owner, which is the server's login, or a superuser can drop or disable the trigger". That describes one login that runs the migrations and serves, the only setup the template described, and the one its Compose file and CI use.

Since #149, build-and-deployment.md has the SQL for a second one, [two database roles](../product/build-and-deployment.md#two-database-roles): `bento migrate` connects as a role that owns the schemas, and the instances as another that may only read and write rows. The server's login then owns no table, so the records withstand more than ADR 0046 says. Whoever decides whether a second role is worth its setup needs to read that here too.

The template could set the second role up for every project, with grants in its migrations. But the roles are each project's own, names and passwords included, and a grant to a role that does not exist fails its migration, as it would in development and CI.

## Decision

- **With one login, as by default, ADR 0046 stands as written.** The server's login owns the tables, since it ran the migrations, and can drop or disable the trigger with DDL.
- **With two roles, the server's login cannot turn the refusal off.** The migration role owns the tables, the triggers and the functions they run. Postgres refuses the server's login when it tries to disable or drop a trigger, to replace its function, or to truncate a table. Of what ADR 0046 lists as getting past the trigger, a superuser is left, and the migration role, with whoever may act as it. An administrator that made the role may, even one that is no superuser: it gives itself the role, and can then disable the trigger.
- **That rests on a login that may only read and write rows.** As the section's SQL makes it, it is no superuser, may not manage roles (`CREATEROLE`), owns nothing, the database included, may create in no schema, `public` included, and belongs to no role that may do more: neither the migration role, nor a predefined one, such as `pg_write_all_data`, which may write to every table, or `pg_execute_server_program`, which runs programs on the database's server. A project that changes any of that may give it a way around. A login that [RB-08](../product/runbook.md#rb-08-rotate-a-secret) makes belongs to `app_instance` alone, and is refused as that role is. And the migration role's password is only where `migrate` runs, never in the instances' environment, which a shell in a running instance reads.
- **It rests on the migration histories too, which the section's optional revoke protects,** once it has run for every module, each new one included, as a query there shows. Without it, the server's login can edit a module's history, and the next `migrate` then skips a migration, or runs an old one again as the migration role: a trigger that a later migration adds or changes may then be missing, or be the old one.
- **The template offers the second role, and does not set it up.** A project that wants its records to withstand its own server takes the steps in build-and-deployment.md.
- **The merged migrations' comments describe the default.** The seven that add a trigger say that the table's owner "is the server's login". They stay as merged ([rule 10](../../AGENTS.md#rules)).

## Consequences

- The threat model's THR-25 says what each setup leaves to the server's login: with one login, it can turn the triggers off; with either, it can add a false record.
- The server's login still adds records, as the server must, so with either setup it can add a false one. ADR 0046 leaves inserting alone, and the `change recorded` event in the logs is still the copy outside the database.
- The migration role may still replace the trigger in a migration, as ADR 0046 has a project do that must delete records. Where the instances' role lost `DELETE` on them, as the section offers, the project grants it back.
- No test covers the two roles: CI's login is a superuser. The section says when its SQL last ran, and what the instances' role was refused. A change to the trigger, or to who runs the migrations, repeats that run.
