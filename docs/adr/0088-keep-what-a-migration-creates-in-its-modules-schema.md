# 0088. Keep what a migration creates, and the bodies it writes, in its module's schema

- Status: accepted
- Date: 2026-12-22
- Amends [0005](0005-postgres-schema-per-module.md)

## Context

[ADR 0005](0005-postgres-schema-per-module.md) gives each module a Postgres schema of its own, which holds all of its tables, and rule 4 of [AGENTS.md](../../AGENTS.md#rules) has modules own their data: never query, join or add a foreign key to another module's tables, since a module may have a database of its own ([ADR 0012](0012-module-resources.md)). The [guide](../guides/change-the-database-schema.md#how-migrations-run) says that a module changes only its own schema. `cargo xtask migrations` held tables and indexes to that: it refused one that a statement names without the module's schema, and a statement whose words name another module's schema.

The review of the migrations that #135 asked for found what the check let through (its M-6), and #151 asked for a rule:

- **What else a migration creates.** A function, a procedure, a type, a domain, a sequence or a view could be created without a schema, or in `public`. Postgres puts an object created without a schema "in the first valid schema named in `search_path`", by default `"$user", public`. Nothing in the repository sets `search_path`, sqlx runs a migration's file as written, and no schema is named after the development login, `bento`. On Postgres 16.15, as `bento`, which owns its database, a function, a type, a sequence and a view created without a schema each landed in `public`, in a transaction that was rolled back, on 2026-12-22. `public` is no module's: in the central database, every module without a database of its own shares it, two modules' objects of one name collide there, and dropping a module's schema, as [a new project](../guides/new-project.md) does to remove `orders`, leaves them behind.
- **What a body names.** The check skipped the text of a quoted string, as is right for a default or a message, and a function's body is one. So a body could name another module's schema: a users function that counts `orders.orders`, or a `DO` block that updates it. Postgres runs a body as SQL, a `DO` block's as the migration runs and a function's at each call, so it reaches into another module's data as a query in code would, and fails where that module has a database of its own.

On `main` at `0863c75`, no migration does either. The 30 migrations create seven functions, each `<module>.refuse_change_edits()`, whose body raises an error that names its own table, and no type, domain, sequence or view, and they run no `DO` block. #151's example migrations of both kinds passed the check.

[xtask's rules](../../xtask/AGENTS.md) make a change to what a check allows an architecture decision. The alternatives were:

- leaving both to review, which found the gap but no migration that falls into it;
- having each migration set `search_path` to its module's schema, which would place an unqualified name, but leave it unqualified where every table's is written out, and leave bodies unread;
- parsing the SQL with a crate such as `pg_query`, which compiles Postgres's own parser, written in C, for a check that is a lint, not a parser.

## Decision

- **What a migration creates is named in its module's schema.** The check reads the name of each function, procedure, type, domain, sequence, view and materialized view that a migration creates, after `OR REPLACE`, `UNLOGGED`, `RECURSIVE`, `MATERIALIZED` and `IF NOT EXISTS`, as it reads a table's. One without a schema, or in `public`, is refused: `` `touch` is not in the users schema. Name it `users.touch`: what a module creates lives in its own schema, never in `public`, which every module shares.`` One in another module's schema is refused as any statement that names it is. A temporary sequence or view is left alone: it lives in a schema of the session's own, and Postgres refuses to name another ("cannot create temporary relation in non-temporary schema"). The check now reads the table of a rule, `CREATE [OR REPLACE] RULE … ON <event> TO <table>`, as it reads a trigger's: one without the module's schema, or in `public`, is refused with the message for a table, and a rule on a table that the migration did not create needs a lock timeout first, since on Postgres 16.15 it held an `AccessExclusiveLock` on that table, which blocks every read and write of it, until the transaction ended.
- **No body names another module's schema.** In `CREATE FUNCTION`, `CREATE PROCEDURE` and `DO`, with `OR REPLACE` or without, the check reads each quoted string, between `$$` or in quotes, as it reads a migration, and refuses a word that names another module's schema, with the message for a statement's own words. A body counts its lines from its own start, so the finding names the statement's line, and a statement gets one such finding, whether its words, its body or both name the schema. In a body, as in a migration, comments and strings are text, and no other rule reads it. A body in SQL's own form, `BEGIN ATOMIC … END`, whose statements each end with `;`, stays part of the statement that creates it, as Postgres reads it: its words are the statement's, and no string of that statement is read as a body. So does a rule's list of actions, `CREATE RULE … DO ALSO (…; …)`: as psql does, the check ends a statement only at a `;` outside parentheses, and ignores a `)` that closes no `(`, so that it hides no statement after it.
- **Neither takes `-- safe:`**, as the module's own schema never did: following the rule always costs little.

## Consequences

- A new migration that breaks either fails `cargo xtask migrations`, and so CI's Migrations job, and `every_migration_follows_the_rules`, which reads every migration. The template's migrations pass.
- A body's alias, variable or record named like another module, such as an alias `orders` whose `orders.total` a users function reads, is refused as a statement's always was, and takes no `-- safe:`: rename it.
- Not checked, and left to review: kinds that the rule does not list, such as aggregates, operators and casts; `ALTER` or `DROP` of the new kinds; `CREATE SCHEMA` and `CREATE EXTENSION`, which reach past one module; and in a body, a name in a string, such as SQL that the body runs with `EXECUTE`, a name built at run time, a function's own `SET search_path`, and what a `DO` block does as the migration runs, such as the tables it locks or the rows it changes.
- A project made from an earlier commit that copies the check runs `cargo xtask migrations --all` with it first. A merged migration that it names cannot change, so `--all` and `every_migration_follows_the_rules` fail on it until the check can list such migrations, which #151 plans with its rule on locks.
