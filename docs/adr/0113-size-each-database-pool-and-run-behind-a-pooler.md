# 0113. Size each database pool by its own variable, and let a connection pooler stand in front of Postgres

- Status: accepted
- Date: 2026-12-23
- Amends [0012](0012-module-resources.md)
- Amended by [0125](0125-refuse-to-start-where-requests-could-run-each-others-statements.md): a command stops as it starts where a pooler could mix up its clients' statements
- Amended by [0136](0136-keep-each-pools-connections-open.md): a pool of `serve` keeps connections open, all of them by default, where "no connection kept open for nothing" stood
- Amended by [0247](0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md): each connection of a pool sets `lock_timeout` as it opens, but for those that a pooler lends for a transaction, and `migrate` has a connection of its own

## Context

Each process keeps a pool of connections for each distinct database URL ([ADR 0012](0012-module-resources.md)). One setting, `DATABASE_MAX_CONNECTIONS`, 10 by default, sizes them all, nothing measures them, and nothing said how to run behind a connection pooler, such as PgBouncer or RDS Proxy ([#86](https://github.com/nilesuan/bento-rs/issues/86)). Eight modules, each with a writer and a reader of its own, make 16 pools and up to 160 connections in one process, and Postgres takes 100 by default.

On 2026-12-23, a debug build of the server, on 4 cores, against PostgreSQL 18.7 and PgBouncer 1.26.2, showed:

- **A pool larger than what Postgres takes is worse than a small one.** Of 60 requests at once, on a server that had 9 connections for them, 12 failed with 500 after 5 seconds with a pool of 20, and none with a pool of 5. A request for which sqlx has begun to open a connection waits for that one alone, and takes none that others give back meanwhile. Small pools cost little: 180 requests, 60 at once, took at most 0.71 s with a pool of 1, and 0.48 s with a pool of 10.
- **A full pool fails requests and readiness alike.** While statements that waited for a lock held a whole pool, each other request got 500 after 5 seconds, and `/health/ready` 503 after 5 seconds. Both recovered by themselves.
- **The workers can fill the pool that they share with requests.** Eight jobs that waited for a lock, as many as `JOBS_CONCURRENCY` allows by default, held 8 connections. In a pool of 8, 40 of 200 requests then failed; in a pool of 10, none did.
- **PgBouncer in transaction mode**, which lends a connection to Postgres for one transaction at a time, clashed with how sqlx connects:

| What was run through it | Result |
| --- | --- |
| `serve`, with PgBouncer's defaults | It stops: `unsupported startup parameter: extra_float_digits`, which sqlx sends |
| `serve`, with PgBouncer told to ignore that parameter | 300 requests that read and write, over REST and GraphQL, 60 at once, all answered, and the jobs ran |
| The same, with `max_prepared_statements = 0`, PgBouncer's default before 1.24 | It stops: `prepared statement "sqlx_s_1" already exists` |
| `migrate`, while other clients used PgBouncer | Still waiting when it was stopped, after 5 to 12 seconds, in 6 of 6 runs, for a lock that it had left on another of PgBouncer's connections; straight to Postgres, it takes half a second |
| Two `migrate` at once, on one connection of PgBouncer | Both took the lock, and one failed with `relation "users" already exists`, in 2 of 2 runs |

Alternatives:

- **Keep one size.** A replica, a module's own database, the API and the workers do not need the same, nor do their servers allow the same.
- **Take the size of the variable that first names a URL, or the largest of several.** The first depends on how the modules are called, and both leave a size that someone set without effect, in silence.
- **More settings:** connections kept open, how long an idle one or an old one lives, how long a request waits. Nothing measured asks for them.
- **Pools of the workers' own, in the same process.** Every deployment would open twice as many connections. `bento work` already runs the workers in a process of their own, with its own pools.
- **A connection of its own for the readiness probe, or a look at how full the pool is.** An instance with a full pool would stay in service, and answer each request with 500 after 5 seconds. How full it is does not tell a busy pool from a database that hangs.
- **A setting for poolers**, which stops sending `extra_float_digits`. The server would not start without it, and leaving the parameter out costs nothing: since Postgres 12, a float is written with every digit it needs without it.
- **Migrations through the pooler**, with a lock that a transaction holds. It takes a second connection for as long as they run, and sqlx's own lock turned off, which sqlx warns "can lead to errors or data loss" when several processes migrate at once.
- **A variable for the URL that migrates.** `migrate` is a command, which already takes settings of its own where it has a role of its own ([ADR 0105](0105-keep-the-servers-login-from-turning-off-the-refusal-with-a-migration-role.md)).

## Decision

- **Each variable that names a database gets one that sizes its pool**: `DATABASE_MAX_CONNECTIONS`, `DATABASE_READ_MAX_CONNECTIONS`, `<MODULE>_DATABASE_MAX_CONNECTIONS` and `<MODULE>_DATABASE_READ_MAX_CONNECTIONS`. Unset, a reader's size is its writer's, and a module's writer's is `DATABASE_MAX_CONNECTIONS`.
- **There is still one pool for each distinct URL.** Two variables that name one URL with two sizes stop the start with a configuration error that names both, and so does a size for a URL that is not set: neither could do what it says.
- **sqlx's other settings stay as they are**: no connection kept open for nothing, 10 minutes for an idle one, 30 for any, and 5 seconds, which the server sets, for a request to wait.
- **The workers use the pools of their process.** One that runs them has a pool larger than `JOBS_CONCURRENCY`; one that must keep its requests apart from them leaves them to `bento work`.
- **A full pool fails readiness**, after 5 seconds, as a database that does not answer does: that is what a request would get.
- **The server runs behind a pooler in transaction mode, without a setting for it.** Connections start without `extra_float_digits`. Nothing but `migrate` keeps state in a session from one transaction to the next: no `SET` but `SET LOCAL`, no advisory lock but a transaction's, no `LISTEN`, no temporary table.
- **`migrate` connects to Postgres itself**, never through a pooler, and every other process runs with `DATABASE_RUN_MIGRATIONS=false` there.
- **Two metrics show each pool**, under the names of OpenTelemetry's semantic conventions, 1.46.0: `db.client.connection.count`, with `db.client.connection.state`, `used` or `idle`, and `db.client.connection.limit`. `db.client.connection.pool.name` is the variable that names the pool's URL, the central one where several do, or else the first by the alphabet. Nothing in a metric comes from the URL itself, so the conventions' `server.address`, `server.port` and `db.namespace` are left out.

What a pooler needs of the server is built with this record. The sizes and the metrics come in pull requests of their own: until then, `DATABASE_MAX_CONNECTIONS` sizes every pool.

## Consequences

- [Run the image](../guides/run-the-image.md#4-count-the-databases-connections) says how to count a deployment's connections, and [how to put PgBouncer or RDS Proxy in front](../guides/run-the-image.md#5-put-a-connection-pooler-in-front-of-postgres). RB-07 says [what a full pool looks like](../product/runbook.md#rb-07-a-dependency-is-down).
- A deployment that sets no size keeps its pools of 10.
- When Postgres is what is slow, every instance's pool fills, and all may leave the load balancer at once. Each returns when a connection is free.
- New code keeps nothing in a session, which only a review checks. No PgBouncer runs in CI: a unit test holds the parameters that connections start with, which does not show that a new version of sqlx or PgBouncer still works with the other: run the guide's check again when either changes how it prepares statements.
- RDS Proxy was not run: what the guide says of it comes from AWS's pages.
- The conventions still call the two metrics' names "Development", and renamed the second from `db.client.connection.max` in 1.45.0. If they rename one again, the server keeps its own until a decision to follow.
- sqlx does not say how many requests wait for a connection, nor for how long. The log does, for a wait of 2 seconds or more.
