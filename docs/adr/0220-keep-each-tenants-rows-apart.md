# 0220. Keep each tenant's rows apart in one database, where Postgres hides those of every other tenant

- Status: accepted
- Date: 2027-01-01
- Amends [0005](0005-postgres-schema-per-module.md): a table says whose rows it holds, and Postgres hides a tenant's from the others
- Amends [0012](0012-module-resources.md): a `Database` gives adapters an executor of its own, in place of sqlx's pool
- Amends [0019](0019-background-jobs.md): a job holds the tenant that it was queued for, and runs for it
- Amends [0042](0042-erase-a-user-in-every-module.md): a deleted user's data is erased in each tenant that they were ever in
- Amends [0086](0086-let-a-job-be-unique-by-a-key.md): a job's key is one in its tenant
- Amends [0105](0105-keep-the-servers-login-from-turning-off-the-refusal-with-a-migration-role.md): with tenants on, the server's login must not own the tables
- Amends [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): what an encrypted value is tied to may gain the tenant of its row later, and nothing else
- Amends [0185](0185-tell-a-rows-fault-from-its-tables-by-what-else-postgres-writes.md): with tenants on, keys are changed by a login that Bento's own row policies bind, and the start refuses any other that could hide rows from it
- Related: [0221](0221-give-each-tenant-policies-of-its-own.md), who may do what in a tenant, and [0222](0222-let-one-account-belong-to-several-tenants.md), who belongs to one

Nothing here was built when this was accepted. What it was tried with is not kept in this repository.

## Context

One deployment is to serve several organizations, its tenants, each with people, roles and data of its own ([#88](https://github.com/nilesuan/bento-rs/issues/88)). The issue settles that the data is in one database, with the tenant on each row, and with row-level security behind the code: Postgres then hides what a query forgot to leave out. A database or a schema for each tenant needs migrations and connections for each, and a tenant that must be alone can have a deployment of its own, as today.

What was open is how the tenant gets to Postgres, what a table looks like, how a deployment turns this on, and what becomes of the release before, which goes on serving during a rollout. The adapters have some 110 places that ask Postgres something, 84 of them in a single statement outside a transaction, and each project has more.

Everything below was tried on 2026-12-31 (UTC), on PostgreSQL 18.7, straight and behind PgBouncer 1.26.2 in transaction mode, with two million rows: one tenant with a million, and 1,000 with 1,000 each.

**How the tenant gets to Postgres:**

1. **Each method of a port takes it**, and each query names it. The compiler then finds who forgot it in the code, and nothing finds it in the SQL. Bento's ports have some 180 methods, and each project's come on top.
2. **It is set on the connection** for as long as a request has it. A pooler gives that connection to somebody else after each transaction ([ADR 0113](0113-size-each-database-pool-and-run-behind-a-pooler.md)).
3. **It is set for one transaction**, with `set_config('bento.tenant', …, true)`, which ends with it. A single statement then needs a transaction around it.

**Whom Postgres hides rows from.** Never from a superuser or a login with `BYPASSRLS`, and not from the tables' owner either, unless each table says `FORCE ROW LEVEL SECURITY`.

## Decision

### Whose a row is

**Each module lists its tables, and says of each whose rows it holds**, in its manifest. A test of each module reads its schema, and fails for a table that is on no list.

| | Its rows are | Such as |
| --- | --- | --- |
| A tenant's | hidden outside their tenant | orders, files, invitations, records of changes |
| A tenant's, and looked up across tenants too | hidden outside their tenant, unless the code asks for all of them | roles, groups, policies, service accounts, who belongs to a tenant |
| The deployment's | not hidden, by a reason that the list gives | people's accounts, their passwords and sessions, rollouts, keys, jobs and emails that wait |

A person's account is the deployment's, since it may belong to several tenants ([ADR 0222](0222-let-one-account-belong-to-several-tenants.md)). Jobs, emails and sessions name their tenant in a column, for the code that takes them up. No tenant's people read those tables, and the server has to find what is due in any of them.

**A table with encrypted or signed rows is looked up across tenants**, since its module's key changes in all of them at once. The program does not start with a list that says otherwise.

**A table of a tenant's has one more column, filled from the first release on:**

```sql
tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000'
```

- **All zeros stand for the deployment itself**, so that there is no null to forget in a comparison or in a unique index. A deployment without tenants holds nothing else.
- **No statement of an adapter changes.** An `INSERT` of the release before, which knows no such column, writes the deployment's zeros. Once tenants are on, the default is the tenant of the transaction instead, so that each `INSERT` gets it.
- Adding it to two million rows took 2 ms, since Postgres computes the default once and rewrites nothing. So the second release that [#567](https://github.com/nilesuan/bento-rs/issues/567) was filed for, which was to make the column `NOT NULL`, is not needed.
- It is the one default in the schema besides that of the migration history, which so far left every value to the code.
- **What is encrypted in a tenant's row is tied to the tenant, and a signature covers it**, so that nobody who can write to the database moves either to another tenant. Where the row names none, both leave it out. So what was written before there were tenants still opens and counts, and an older release reads what this one writes, until the first tenant is made.
- A name that was unique in the deployment is unique in its tenant: a unique index on `(tenant_id, name)`. A list's index begins with `tenant_id`.

**A policy hides the others' rows**, for reading and writing. `bento.tenant` is the setting that names the tenant of a transaction, and zeros stand for it where there is none:

- On a tenant's table, `tenant_id` is equal to it. Asking for every tenant there, with `*`, is an error, and not an empty answer.
- On one that is looked up across tenants, `tenant_id` is between it and itself, or for `*` between all zeros and the highest id that there is.

Each lets an index that begins with the tenant answer a list that names no tenant, where "equal, or every one" made Postgres read the whole table: the newest 20 of a small tenant took 0.02 ms with the first and 1 ms with the second, where that took 336. But with a range, Postgres does not see that the index has the rows in order. For the newest 20 of the tenant with a million it sorted them all, in 0.7 s. So on those few tables, which are Bento's own, each list names its tenant too, which takes 0.03 ms.

A view reads with the rights of whoever asks (`security_invoker`, from PostgreSQL 15 on), or it would show everybody's rows.

### How the server says which tenant it is

**`Database::writer()` and `reader()` give an executor of Bento's own**, which takes the same calls as sqlx's pool, so that adapters read as before. While tenants are off, it does what the pool does. While they are on, it begins each transaction with the tenant, in one message, and puts a single statement in a transaction of its own.

**The tenant is that of the task**, set around each request and each job in one place in `framework`, from the same token or job as the `Actor`, which holds it too, for the layers that know no database. That is how a caller's reads go to the writer after they write ([ADR 0087](0087-send-a-callers-reads-to-the-writers-after-they-write.md)).

**With tenants on, a statement without a tenant fails before it is sent.** So does one in a task that a request spawned, since the tenant does not go along. Work that is the deployment's says so, and work across tenants asks for `across_tenants()`, by name, where a reviewer sees it: keys that are renewed, rows past their time, stored contents that no file names any more, and access's look at both of its layers.

**A module whose tables are all the deployment's works for the deployment, whoever asks**, by what its list says. Nothing in its code does.

**A job runs for the tenant that it was queued for**, which is that of the request or the job that queued it. A queue keeps it with the job, and a job's unique key is one in its tenant. Work for one tenant cannot queue a job for another. The deployment's may queue one for any.

**What is kept outside Postgres has its tenant too:** a module's cache puts the tenant in front of its keys, unless all the module has is the deployment's; and an adapter in memory keeps a store for each tenant. So the same contract tests hold for each adapter.

### Turning it on

Tenants are a module with a switch, off by default ([ADR 0170](0170-turn-apis-and-modules-on-with-switches.md)): `tenants` in `app.toml`, or `TENANTS_ENABLED`. Until then each table has the column, with zeros in it, and the index, and Postgres hides nothing.

1. **Every instance runs this release or a later one.** One before it does not know that a job can be a tenant's, and would run it as the deployment's.
2. **The server gets a database login that does not own the tables**, as [two database roles](../product/build-and-deployment.md#two-database-roles) has it. The owner's runs `bento migrate`, and the server has `DATABASE_RUN_MIGRATIONS=false`.
3. **`bento migrate`, with the switch on, does the rest** for each table on the lists, in a transaction that waits five seconds at most for its lock: the default, the policy, row-level security, and the names' old unique constraints, which it drops. It does so again for what a later release adds.
4. **The servers start with the switch on.** Those that still run without it go on: no transaction of theirs names a tenant, so that they see the deployment's rows, which are all there are until the first tenant is made. They leave a tenant's job to an instance that has tenants, as they leave one of a module that is off.

**`serve`, `work` and every command that reaches these tables ask Postgres, of each, whether it hides rows from them** (`row_security_active`), and stop where it does not, with an error that names the login, the table and the step that is missing. The one question covers a superuser, `BYPASSRLS`, the owner, and a table that was forgotten. They stop as well for a policy that somebody added and that shows their login more, since Postgres shows what any of them allows, and on a table that is looked up across tenants for one that hides anything from it, which a change of keys would miss.

**Turning tenants off again deletes nothing, and shows nobody more.** Postgres goes on hiding what tenants have, and the servers find the deployment's rows alone. The jobs of tenants wait for a day, and are then dead jobs, which an admin can retry ([ADR 0040](0040-leave-a-newer-releases-jobs-and-built-ins.md)).

### Erasing

- **A deleted user** is erased in each tenant that they were ever in, and in the deployment's own rows: `framework` runs each module's eraser once for each, with that tenant set. An eraser reads as it does today.
- **A deleted tenant** is suspended at once, and erased after 30 days: every row that is its, table by table from the lists, in batches, and with the files' contents. No module writes code for it. **Its records of changes stay**, since a trigger refuses to delete any ([ADR 0046](0046-refuse-edits-to-records-of-changes.md)). They hold ids and the names of roles, groups and policies, and are the deployment's proof of who did what.

### Data from before

`bento tenants adopt` makes a first tenant and gives it all that the deployment has, in batches, for whoever turns tenants on later. It signs each row of `access` and `identity` anew, so it has the keys, and it connects as the owner, from whom Postgres hides nothing. The records of changes stay the deployment's.

## Not taken

- **`FORCE ROW LEVEL SECURITY`, so that the owner may serve too.** The issue asked for it. But then the owner's `pg_dump` stops with an error, and whoever has the server's login can turn it off again. A login of the server's own keeps both, and is what this project already advises.
- **Row-level security on for every deployment**, tenants or not. A backup that signs in with `pg_read_all_data`, and no `BYPASSRLS`, would stop with the upgrade. It did in the trial.
- **A policy that lets a statement without a tenant find nothing at all.** Servers of the release before would then have to stop first. What it would have caught, the executor refuses.
- **The tenant in each query, and nothing in Postgres.** One query that forgets it shows a company's data to another, and nobody notices.
- **A second login for what goes across tenants**, or views that the owner has. Each is one more thing to set up, or to keep in step with its table.

## Consequences

- **With tenants on, a single statement takes four round trips to Postgres where it took two**, since sqlx first asks whether a connection is alive. Without a network, that was 0.6 ms for 0.3. A transaction takes none more. Without tenants, nothing changes.
- 6,400 statements for three tenants, 32 at a time over 4 connections, each found their own tenant's rows alone, straight and behind PgBouncer. So did those after a caller who went away in the middle of a statement, after an error, and after a list that was read halfway.
- **It guards against a mistake in Bento's or a project's code, and not against whoever can run SQL of their own** with the server's login: they can name any tenant. The [threat model](../product/threat-model.md) says so.
- A project's module needs, for each table, a column, an index that begins with the tenant, and a line on its list. Nothing in its queries changes. A module that says nothing of its tables stops the start once tenants are on. `cargo xtask new-module` writes all of it, with the test that compares the list with the schema.
- **What a module deletes after a while, it looks for in every tenant**, with `across_tenants()`. A sweep that forgets it fails, and deletes nothing.
- A function of a project's that takes a `&PgPool` from `writer()` takes the new type instead: [`UPGRADE.md`](../../framework/UPGRADE.md) says how.
- **A backup that does not connect as the owner needs `BYPASSRLS`** once tenants are on.
- A foreign key and a unique index see every row. So an id of another tenant's could be linked to, by code that takes one from a request without looking it up. The contract tests ask for that.
- CI signs in as a superuser, from whom nothing is hidden. The tests of tenants use a second login, which they make themselves.
- The old unique constraints go for every deployment one release later, which is what #567 is left with.
