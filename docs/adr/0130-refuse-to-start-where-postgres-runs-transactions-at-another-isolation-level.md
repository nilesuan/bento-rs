# 0130. Refuse to start where Postgres runs transactions at another isolation level

- Status: accepted
- Date: 2026-12-24

## Context

The Postgres adapters settle races with the database's own locks. A change to a user's sessions, password or links waits for that user's lock, then reads what the lock protects: a refresh saves no token in a session that a sign-out has just ended, and a password reset saves no password once an erasure has deleted its link. Others count on Postgres to look again at a row that a statement waited for: `UPDATE … WHERE`, `INSERT … ON CONFLICT`, and claims with `FOR UPDATE SKIP LOCKED`.

Both hold at `READ COMMITTED`, Postgres's default, where each statement sees what was committed before it began. At [`REPEATABLE READ` and `SERIALIZABLE`](https://www.postgresql.org/docs/18/transaction-iso.html), every statement of a transaction sees what was committed before the first one began. Here the first is the one that waits for the lock, so the rest never see what was committed during the wait. And a statement that finds a row changed since then fails, with "could not serialize access". Whoever runs the database can choose another default for the server, a database or a role, with `default_transaction_isolation`, and no document of the template said what the server needs (#358).

On 2026-12-23 and 2026-12-24, on PostgreSQL 18.7:

- **Identity's own code, two changes at a time behind the user's lock.** Each pair ran 20 times at each level, with the same outcome every time:

  | The first, then the second | `read committed` | `repeatable read` | `serializable` |
  | --- | --- | --- | --- |
  | A sign-out, then a refresh of that session | The refresh is refused | **The session goes on, with a new token** | The refresh fails |
  | A refresh, then the end of all the user's sessions, as a password reset does | All end | **The new token still works** | None ends: the second fails |
  | A refresh, then the user's erasure | No token is left | **The new token is left** | The tokens stay: the second fails |

- **`bento serve`, with 200 sessions a run.** One client refreshed a session all the time while another signed it out, or reset its user's password. At `repeatable read`, on 0.2.0, 74 of the sign-outs and 80 of the resets failed with 500; on `ef56681`, of #337, 60 and 64. At `read committed`, none failed, and every session ended.
- **The database tests of `a131dc6`, of #337.** At `repeatable read`, nine of them failed, and at `serializable` eight. Two of the nine show that an erased user keeps a password, or gets one back from a reset. The others show changes to roles and jobs that fail when they are made at once.

Alternatives:

- **Only write it down.** Nothing would show that a document was missed until a sign-out did not hold.
- **Set the level on each connection.** Straight to Postgres that works, in the URL's `options` or with a `SET`. PgBouncer 1.26.2 refuses such `options`, and in transaction mode it hands the session that a `SET` changed to another client.
- **Name the level as each transaction begins,** `BEGIN ISOLATION LEVEL READ COMMITTED`. The adapters begin one in over 40 places, and each new one would have to remember it. Statements outside a transaction, such as a claim of jobs, would still run at the default.
- **Make every adapter right at every level,** which means to retry what Postgres refuses, and to take each lock before its transaction begins. That changes them all, for a setting that nobody is known to use.
- **Ask on every new connection, or when `/health/ready` is asked,** to notice a change while servers run. That costs round trips for good, for something that changes once, if ever, and behind a pooler a new connection says nothing of the pooler's others.
- **Take `read committed` alone.** Postgres runs `read uncommitted` in the same way, so that would stop servers where nothing is wrong.

## Decision

- **As every command that connects to a database starts, `Resources::connect` asks each distinct database URL for its `default_transaction_isolation`** (`platform::database::default_isolation`), once it knows how connections reach Postgres ([ADR 0125](0125-refuse-to-start-where-requests-could-run-each-others-statements.md)). Unless the answer is `read committed` or `read uncommitted`, the command stops, with an error that names the variable and the level. That includes the URLs that are only read from, and `migrations`, with which a deployment begins, so that it stops before anything changes.
- **It asks without a prepared statement,** so that behind a pooler that mixes statements up, and that ADR 0125's check missed, the answer that the error prints is no other client's.
- **Adapters count on `READ COMMITTED`.** No transaction names a level. One that needs another names it as it begins, and tries again when Postgres refuses it.

## Consequences

- A deployment at another level sets it back before it upgrades. Where others need that level in the same database, it sets `read committed` for the role that the server connects as, in that database: `ALTER ROLE … IN DATABASE … SET`, which counts before what the role, the database or the server has.
- A start costs one round trip more for each database URL, on a connection that its pool keeps.
- **A change while servers run goes unseen.** A connection keeps the level that it began with, so servers take a new one as their connections are replaced: restart them after a change.
- **Behind a pooler, a start can miss a change as well, until the pooler has replaced its own connections.** On 2026-12-24, with two PgBouncers 1.26.2 that shared an address, and with eight, 1 and 12 of 20 starts went on after the database's level was set to `serializable`, and 19 and 13 of 20 after it was set back, while other clients still got `serializable`. Once each PgBouncer was told to `RECONNECT;`, every start was right. A session that another client of the pooler, with the same role and database, changed with a `SET` goes unseen too: give the server a role of its own there.
- A replica that is `serializable` by its own configuration refuses every query. The start stops there too, with Postgres's words, "cannot use serializable mode in a hot standby".
