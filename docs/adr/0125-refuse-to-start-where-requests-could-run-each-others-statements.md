# 0125. Refuse to start where requests could run each other's statements

- Status: accepted
- Date: 2026-12-23
- Amends [0067](0067-check-the-code-for-forbidden-patterns-with-ast-grep.md) and [0113](0113-size-each-database-pool-and-run-behind-a-pooler.md)

## Context

[ADR 0113](0113-size-each-database-pool-and-run-behind-a-pooler.md) lets PgBouncer, in transaction mode, stand in front of Postgres. sqlx prepares a statement in one round trip and runs it in the next, and in between PgBouncer may lend the connection to another client. When that client's statement has the same name, it takes the first one's place, and the first client's values run it. Postgres refuses that where the two statements take different values, so most requests fail. Where they take the same, it runs, and no error says so. Two setups give the statements of two clients one name:

- **`statement-cache-capacity=0` in the database URL.** The usual advice for a client behind PgBouncer was to turn its prepared statements off, and this parameter seems to do that. But sqlx still prepares each statement then, without a name.
- **A pooler that passes names on as they are.** sqlx calls the statements of every connection `sqlx_s_1`, `sqlx_s_2` and so on. PgBouncer gives each a name of its own from 1.21 on, unless `max_prepared_statements` is 0, the default before 1.24. Behind one that does not, a server mostly stops as it starts, with `prepared statement "sqlx_s_1" already exists`, but not always. Behind one process of PgBouncer 1.23.1, it started in 7 of 14 tries with a pool of 1 connection, and in none of 96 with a larger pool. Behind three that share an address, it started in 11 of 24 tries with the default pool of 10, and in all of 24 with a pool of 1. And one that already runs when PgBouncer's setting changes keeps running.

On 2026-12-23, `serve` ran through PgBouncer in transaction mode, whose every process had 5 connections to PostgreSQL 18.7, while users signed in and read, and an admin deleted other accounts. Half of the requests failed, or more:

| Build | PgBouncer | Requests | Users who asked for no change, and lost data |
| --- | --- | --- | --- |
| 0.2.0 | 1.26.2, with the parameter in the URL | 9,177, from 24 users | One lost all their orders, another a link that was emailed to them |
| 0.2.0 | The same | 3,086, from 8 users, two at once | One lost all their orders |
| `18ddcec`, of `main` | The same | 20,177, from 24 users | Two lost a link that was emailed to them |
| `2767208`, with ADR 0113 | 1.26.2, with `max_prepared_statements = 0`, and 3 servers with a pool of 1 | 11,019, from 12 users | One lost all their orders |
| 0.2.0 | 1.23.1, with its defaults: three processes that share an address, and a server with a pool of 10 | 17,671, from 12 users | Two lost all their orders |
| 0.2.0 | 1.23.1, with its defaults, and 2 or 3 servers with a pool of 1 | 15,093 in 3 runs, from 12 users each | None |
| `ed3a3a8`, of `main` | The same, with 3 servers | 10,231 in 2 runs, from 12 users each | None |
| 0.2.0 | 1.26.2, with `max_prepared_statements` set to 0 while a server with a pool of 10 ran | 8,739, from 12 users | None |

The job that erases a deleted user's data runs `DELETE FROM orders.orders WHERE customer_id = $1`. It took another request's user id for `$1`. A signed-in user could aim that at another, who lost all their orders in 3 of 4 runs with the parameter, and in none of 1 without it. Nothing recorded who did it. No answer, of about 180,000, held another user's data, and no pair of the 190 statements that 0.2.0's database tests run outside a transaction would show it to an ordinary user. Straight to Postgres, or through a PgBouncer that keeps names apart, without the parameter, nobody lost anything.

Migrations have a trouble of their own there. A command that migrates, as every one but `migrations` and `routes` does unless `DATABASE_RUN_MIGRATIONS` is `false`, holds a lock in its session, which PgBouncer gives to others. While other clients used PgBouncer, it waited for good for a lock that it had left on another connection, and so did each `migrate` after it. PgBouncer used to stop such a command by itself, since it refuses `extra_float_digits` by default, which no connection sends any more.

Alternatives:

- **Only warn of it in the guide.** The advice for the parameter comes from elsewhere, an older PgBouncer may already be there, and nothing that an operator sees says what either does.
- **Take the parameter and ignore it.** Whoever set it would believe that statements are not prepared.
- **Refuse the parameter only behind a pooler.** Straight to Postgres, it only makes each query slower, and a URL that has it would stop the servers on the day that a pooler comes in front.
- **Prepare and run each statement in one round trip, or give each connection names of its own.** sqlx does the first only for text without values (`raw_sql`), and has no setting for the second.
- **Ask PgBouncer for its version and settings.** Only a login to its console may, and other poolers answer in other ways.
- **Compare two connections alone.** When several poolers share an address, the two may reach different ones: behind three, 5 of 24 starts passed so.
- **Only log a warning where a pooler gives statements no names of its own, but mixed none up as the check looked.** It might keep them apart in another way. But PgBouncer, [PgDog](https://docs.pgdog.dev/features/connection-pooler/prepared-statements/) and [ProxySQL](https://proxysql.com/documentation/postgresql-prepared-statement-cache) all give them names, and a warning that nobody reads in time saves no data.
- **A setting that vouches for such a pooler.** None is known to need it.
- **Compare the names that a pooler gives two clients.** Several PgBouncers behind one address each count their own: in 8 of 40 starts behind three and eight that keep statements apart, two statements had one name.
- **Check while the server runs, too,** such as when `/health/ready` is asked. Each time, it would open nine connections more, to catch only a pooler that changes under running servers.
- **Let migrations through a pooler,** with a lock that a transaction holds: [ADR 0113](0113-size-each-database-pool-and-run-behind-a-pooler.md) rejects it.

## Decision

- **`platform::database::pool` refuses a URL whose `statement-cache-capacity` is 0,** whatever the URL names.
- **As every command that connects to a database starts, `Resources::connect` looks at how connections to each distinct database URL reach Postgres** (`platform::database::lending`). One connection stays open while eight others come and go. Each prepares a statement of its own, which answers with a mark that no other statement has, the name that the session knows it by, and how many statements the session has run. The command goes on only where every answer shows the same, and that nothing can be mixed up:
  - **The name `sqlx_s_1`, and no more statements than the connection's own,** show a session of its own, as straight to Postgres.
  - **A name of the pooler's own** shows that it lends its connections for a transaction at a time, and keeps statements apart. That is fine, but not for migrations: a command that would run them on that URL stops, with an error that says to run `migrate` straight to Postgres, and everything else with `DATABASE_RUN_MIGRATIONS=false`.
  - **Anything else stops the command,** with an error that names the variable, before it reads or writes anything there: another statement's mark, or an answer or an error that only another can give, a name that is taken or unknown, none at all, one that still holds sqlx's, or `sqlx_s_1` in a session that ran someone else's statements. So do answers that differ, as where only some of the poolers that share an address keep statements apart. sqlx reports no unknown name: it prepares the statement again, by its next name, `sqlx_s_2`, which is refused as well.
- **No code turns one statement's name off.** A ninth ast-grep rule, [`no-unnamed-statements`](../../ast-grep/rules/no-unnamed-statements.yml), refuses `.persistent(…)` and `.statement_cache_capacity(…)`.

## Consequences

- A deployment that has the parameter takes it out before it upgrades, even one straight to Postgres, where it did no harm. One behind a pooler that gives statements no names of its own, such as PgBouncer before 1.24 with its defaults, sets that right first. One whose commands migrate through a pooler in transaction mode gives `migrate` a URL of its own, and the others `DATABASE_RUN_MIGRATIONS=false`. Otherwise no command starts.
- A start opens nine connections to each database URL, two at once, even with a pool of 1, so a role or a pooler that allows one alone is not enough. Where a pooler in session mode has one left, the start waits 5 seconds for the other, then stops, and says so. On one machine, that added a quarter of a second to the start of a debug build.
- The check reads `generic_plans` and `custom_plans`, which Postgres has since version 14.
- Servers that run while a pooler's version or settings change do not check again: restart them.
- **A pooler that keeps statements apart, but by no names of its own, is refused too.** None is known. AWS [says](https://aws.amazon.com/blogs/database/amazon-rds-proxy-multiplexing-support-for-postgresql-extended-query-protocol) that RDS Proxy keeps each client's apart, but not how it names them. A project whose pooler proves safe in another way changes what `Client::shown_by`, in `shared/platform/src/database.rs`, takes for a good name.
- **The check can miss a pooler that mixes statements up,** where it lends each of the nine connections one of its own on which nobody else ran a prepared statement. Of nine connections to eight poolers, two reach the same one, which shows it, unless other clients keep it busy and it lends the two different ones. Each of more than eight poolers behind one address may get one connection alone. And where only one of several is set up wrong, as while they are changed one by one, none of the nine may reach it. A platform that starts a refused process again, as Kubernetes does, gives it another chance each time: one refusal is enough to know that a pooler is wrong.
- On 2026-12-23, by hand, against PostgreSQL 18.7:
  - The check stopped 640 of 640 starts where statements mix: behind PgBouncer 1.20.1, 1.21.0 and 1.23.1 with their defaults, the last with one, three and eight processes on one address, lending its connections in turn, or lending two alone; and behind 1.26.2 with `max_prepared_statements = 0`. It let 640 of 640 through straight to Postgres, in session mode, behind 1.21.0 and 1.23.1 with `max_prepared_statements = 100`, and behind 1.26.2 with its defaults, with one connection, and with three and eight processes. In each case, 8 other clients kept PgBouncer busy during half of the starts.
  - On databases that PgBouncer had lent no connection to before, which are harder to tell, it missed none of 500 starts behind three and eight processes of 1.23.1, whether other clients kept them busy or not, and 5 of 100 behind sixteen, where one server started, and the other four stopped at their next statement. With one of three processes set up wrong, and the others right, it missed 6 of 160, and with one of eight, 43 of 160.
  - `migrate` stopped in 192 of 192 runs behind one to eight processes of 1.26.2 in transaction mode, within 0.5 seconds, and left no lock. It ran in 24 of 24 straight to Postgres and in session mode.
- Tests hold each refusal, against a small pooler of their own, `platform::testing::pooler`. CI runs no PgBouncer.
