# 0247. Let a lock on one table fail only the requests that need it

- Status: accepted
- Date: 2027-01-02
- Amends [0113](0113-size-each-database-pool-and-run-behind-a-pooler.md): each connection of a pool sets `lock_timeout` as it opens, unless a pooler lends it for a transaction, where the role has to set it. And `migrate` takes a connection of its own
- Amends [0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md): the query that each token costs waits 2 seconds at most for a lock, and while the table is locked, one request at a time asks

## Context

`VACUUM FULL`, `TRUNCATE`, `REINDEX` and a hand-written `ALTER TABLE` keep everybody from reading a table until they are done. So does a forgotten transaction that holds such a lock. Each statement that needs the table waits for that, and holds its connection meanwhile. Nothing in the server ends the wait: when Bento gives up on a statement, or the client hangs up, Postgres goes on waiting with it, and the connection is not free before it ends.

So a lock on one table took the connections of every module, 10 by default. Each signed-in request reads the access module's tables, which say what its caller may do, and, without a cache server, the list of revoked tokens ([ADR 0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md)). Ten of them were enough. From then on, requests that need no such table failed too, after 5 seconds, and so did `/health/ready`, on every instance at once ([#605](https://github.com/nilesuan/bento-rs/issues/605)).

**What ends a wait:**

1. `statement_timeout`. It ends every statement that takes longer, such as a report that waits for nobody.
2. `lock_timeout`. It ends one that waits for a lock, and no other.

**Who sets it:**

1. The operator, on the database role. Nobody thinks of it before the first time.
2. The server, in the parameters that each connection starts with. They go before what the role says, so that an operator could not choose another limit there. And PgBouncer refuses a client that sends them: on the day that somebody puts one in front, nothing would start.
3. The server, in a statement on each new connection, which can leave what the role says as it is. Behind a pooler that lends its connections for one transaction at a time ([ADR 0125](0125-refuse-to-start-where-requests-could-run-each-others-statements.md)), the limit would stay on a connection that somebody else gets next.

**What a limit leaves.** Each request that needs the table still holds a connection for 2 seconds, so five a second hold 10. With 20 a second and the limit alone, one in ten of the other requests failed, and half of them took 2.8 seconds or more ([below](#measured)). Against that:

1. A lower limit. It moves the number, and no more: with 200 ms, 50 requests a second hold 10 connections. And then a lock that is over in half a second, as a migration's is, fails requests too.
2. Connections of its own for each module. [ADR 0113](0113-size-each-database-pool-and-run-behind-a-pooler.md) decided against the number of connections that takes, and every signed-in request would fail as before.
3. A number of connections that the statements on one table may hold at once. Set low enough to help, it slows every other day down.
4. A task that asks Postgres who waits, and ends them. It needs a connection of its own, and is late by as much as it waits between two looks.
5. Remember that the table was locked, and have one request at a time find out whether it still is. This takes code for each read, and few reads are made by nearly every request.

## Decision

**A statement waits 2 seconds at most for a lock that another transaction holds**, on a table, an index, a row or the number of an advisory lock. Then Postgres ends it with `canceling statement due to lock timeout`, nothing of its transaction is kept, and its connection is free again. A statement that waits for no lock takes as long as it needs. 2 seconds is what the identity module's writes already had (`platform::database::LOCK_WAIT`).

- **Each connection of a pool asks for that as it opens, where nobody has said how long a statement waits.** A `lock_timeout` of the role, the database, the URL or the server's own settings stays. So does a 0 on one of the first three, which is for good: it turns the limit off.
- **Behind a pooler that lends its connections for one transaction at a time, no connection asks for anything.** The role says it there: `ALTER ROLE <role> SET lock_timeout = '2s'`. A start already asks such a pooler how it lends, and now looks for the limit too. It warns where there is none.
- **`migrate` has a connection without the limit.** Each migration says itself how long it waits, and one process waits for another that migrates until that is done.
- **What may rightly wait for longer says so itself.** What claims an email or saves what became of it, and what makes or changes a module's key, does so with `SET LOCAL lock_timeout`, in a transaction that ends a statement after some seconds, whatever it waits for. The erasure of a user's emails does so with `set_config`, in the statement itself, and waits for a minute: a worker may be sending one of them. A transaction around it would be undone, since an erasure goes on to its next step after a few seconds.
- **What other work hangs on outlasts a migration** (`platform::database::SureWrites`): that an email is to be sent, and that a job is queued, done, dead or due again. Such a write tries again after it has given up, for 8 seconds, since a migration waits 5 at most for its own lock, with everything behind it. Once one has given up, one at a time tries, and the others wait for their turn without a connection. The first that gets through opens the way for all. A single row that somebody holds looks the same, so there the others may wait for 2 seconds too, and no longer. Without all this, a job that is done would run again, and somebody who has just signed up would get an error and no email.

**Of a read that nearly every request makes, one at a time waits for a lock** (`platform::database::CommonRead`). Once one has waited for nothing, one at a time tries, and the others fail without a connection: at once, or within half a second where that one has only just begun, since it may be about to hear that the lock is gone. The first that gets an answer, as soon as that is so, opens the way for all. These are:

- what a caller may do, in the access module, and in a tenant what that gives them besides;
- the list of revoked tokens, where it is in Postgres;
- which user a token of the identity provider's is for;
- whether a feature is on. It is off where that cannot be read, so those requests go on.

The log has a WARN as such a read finds the lock, and an INFO as it gets an answer again, once each for each process.

## Measured

On 2027-01-02, with release builds on 4 cores, PostgreSQL 16.16 on the same machine, a pool of 10, and `access.role_policies` locked for 25 seconds. Signed-in requests, `GET /api/v1/users/me`, came at a steady rate. Beside them, four times a second each, came `/health/ready` and a refresh, which needs no table of the access module's. This is what these two got while the table was locked, but for the first 3 seconds:

| Signed-in requests a second | Before this decision (`180761f`) | The same, with the limit set on the database | After it |
| --- | --- | --- | --- |
| 3 | 132 of 174 failed, half took 5.0 s | none of 174 failed, half took under 0.01 s | none of 174 failed, half took under 0.01 s |
| 20 | 136 of 174 failed, half took 5.0 s | 18 of 174 failed, half took 2.8 s or more | none of 174 failed, half took under 0.01 s |
| 100 | 138 of 174 failed, half took 5.0 s | 18 of 174 failed, half took 2.8 s or more | none of 174 failed, half took under 0.01 s |

In the first 3 seconds, before any read has waited for nothing, none of them failed after this decision, and the slowest took 1.8 seconds. The signed-in requests failed for as long as the lock was held, half of them within 0.01 s, and worked again once it was gone.

## Consequences

- **While somebody locks a table that a request needs to decide who may do what, that request fails**, most of them at once. None is let in without it. They get 503 `request.server_busy` ([0248](0248-answer-503-while-the-database-is-busy.md)).
- **What waited for longer than 2 seconds, and then went on, now fails.** So does a statement that waits behind a migration: while one waits for its own lock, 5 seconds at most by [the rules](../guides/change-the-database-schema.md#the-rules), everything that needs the table waits behind it. A migration that takes less than 2 seconds fails none of them. An upload that fails so removes the content that it had stored, since nothing of its record was saved.
- **A start that needs a locked table ends with the error**, and whoever runs the server starts it again. It hung until the lock was gone.
- Once the lock is gone, the next of those reads is answered, and all after it. Where the client of the one that tried has hung up, it may take 2 seconds longer, since nobody hears its answer.
- **A table that only some requests read still holds a connection for 2 seconds each** ([KI-108](../product/known-issues.md#known-issues)). Where those come faster than a pool of 10 can take, five a second, the others wait too.
- Behind PgBouncer in transaction mode, or RDS Proxy, all this takes the role's `lock_timeout`, which [the guide](../guides/run-the-image.md#5-put-a-connection-pooler-in-front-of-postgres) says how to set.
- A project's own statement that may wait for longer says so itself, its own read that nearly every request makes can be a `CommonRead`, and a write that other work hangs on one of `SureWrites` ([conventions](../conventions.md#transactions-and-locks)). `ALTER ROLE <role> SET lock_timeout = 0` turns the limit off.
- Opening a connection takes one round trip more.
- Where the role says a longer `lock_timeout` than 2 seconds, more than one `CommonRead` may wait at a time: one more begins every 2 seconds.
