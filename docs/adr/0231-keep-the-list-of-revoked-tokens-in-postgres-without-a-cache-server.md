# 0231. Keep the list of revoked tokens in Postgres where there is no cache server

- Status: accepted
- Date: 2027-01-01
- Amends [0026](0026-revoke-access-tokens.md): without a cache server, the list lives in the identity module's database, which every instance shares, no longer in each process. More than one instance no longer requires a cache server for it
- Amends [0099](0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md): the list in Postgres begins again as the one in Redis does, by signs of Postgres's own
- Amends [0186](0186-end-the-sessions-and-links-of-a-user-whose-address-is-corrected.md): without a cache server, a correction stops the person's access tokens at once too
- Amends [0039](0039-delete-rows-past-their-retention-period.md): the hourly sweep also deletes the entries whose tokens have all expired
- Amended by [0247](0247-let-a-lock-on-one-table-fail-only-the-requests-that-need-it.md): the query that each token costs waits 2 seconds at most for a lock on the table, and while that is held, one request at a time asks
- Amended by [0248](0248-answer-503-while-the-database-is-busy.md): while Postgres does not answer, no token gets in, as before, but the request fails with 503 `request.server_busy`, not with 500

## Context

An access token that this server signed is refused before it expires if it is on the list of revoked tokens ([ADR 0026](0026-revoke-access-tokens.md)). With a cache server, every instance shares that list. Without one, each process kept its own ([KI-20](../product/known-issues.md#known-issues)):

- a token that was signed out on one instance worked on every other until it expired, 15 minutes later by default and an hour at most. So did those of somebody whose password was reset, or who was deleted;
- `bento users correct` is a process of its own, so the tokens that it stopped went on everywhere;
- each restart of an instance began its list again, so each deployment cost every client a refresh.

A project that starts without Redis, and later adds a second instance, had this gap from that day, with a line in the log to say so.

Every deployment has a Postgres. The options were:

1. **Require a cache server for a second instance.** An instance cannot tell whether it is the only one, and a small project gets one more server to run for a few rows.
2. **Look the session up with each token**, since its refresh tokens say whether it has ended. It needs no list. But a backup that is put back holds, as live, the sessions that ended since, and lets their tokens in again. A client secret, a deleted user and a deleted service account each need a question of their own.
3. **Tell the other instances with `LISTEN` and `NOTIFY`**, and keep the list in each one's memory, or keep each answer there for a few seconds. A request would cost no query. But the token works until the message arrives, or the seconds are over, and an instance whose connection was lost has missed what was sent meanwhile. Through a pooler, such as PgBouncer in transaction mode, no message arrives at all.
4. **An ordinary table, read with each token.** Each sign-out then waits for the disk, and for a synchronous replica where there is one. A backup or a replica that lagged brings the table back without its last entries, so it needs the rules below as well.
5. **An unlogged table, read with each token.** Postgres writes no log of its rows, and empties it where it may have lost some: once it has crashed, and on a replica that takes over.

## Decision

**Where the identity module has no cache server, the list is an unlogged table in its database**, `identity.revoked_tokens`: a row for each session, client secret, user or service account whose tokens are refused, and until when. The adapter is `PgRevokedTokens`. One instance alone uses it too. With `CACHE_URL` or `IDENTITY_CACHE_URL`, nothing changes. Behind an identity provider nothing reads the list, so it stays in memory.

**One statement asks all that a token needs**, on the writer, never on a replica: whether one of its rows is there, and when the list began.

**The list knows when it began, and refuses every token issued before**, as the one in Redis does. A row of the same table, whose id is all zeros, says when. It counts only:

- while it is there. Whatever empties the table takes it too, a crash, a failover or a hand. Postgres itself tells nobody that it emptied an unlogged table;
- on the Postgres server that it was written on, until that one restarts (`pg_postmaster_start_time()`). Files that are put back may hold older rows, and Aurora keeps unlogged tables through a failover;
- in the database that it was written in. A copy of it on the same server, made with `CREATE DATABASE … TEMPLATE`, has every row as it was, and nothing that was listed since;
- in the transaction that wrote it (`xmin`). A dump that is put back into the same server writes the row in another one;
- for a day after the list was last asked to begin, as each flow that issues a token does. So the start that is left from before a move to a cache server does not count after a move back.

**Where it does not count, the list begins again**, and each client refreshes once. The instance that began it logs a WARN. It never begins earlier than it did before, and a token that was just issued is not refused for its age, both as [ADR 0099](0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md) has it.

**While Postgres does not answer, no token gets in**: the request fails with 500.

**A sign-out is written even if the client hangs up**, and nobody waits for long: Postgres ends a write after 2 seconds, and Bento gives up after 5. A flow that could not list a session has a job do it later ([ADR 0093](0093-list-revoked-tokens-later-when-the-list-cannot.md)).

**Entries end by the database's clock**, and the hourly sweep deletes them.

**`serve` and `work` try the table as they start**, where this server keeps the accounts, and stop if they lack one of the four rights that it takes. The error names the table and the rights.

## Consequences

- Two instances need nothing but Postgres for a sign-out to hold on both, at the next request. This closes the part of KI-20 that is about running without a cache server. A cache server that evicts keys can still drop an entry, and a start still warns of it.
- **Each request with a token costs one query more**, on the identity module's database, unless there is a cache server. That query waits for as long as somebody locks the table against reads, as `VACUUM FULL` and `TRUNCATE` do, and holds a connection of the pool meanwhile, as those on the access module's tables always did (#605). `DELETE` takes no such lock. A release build answered `GET /api/v1/users/me` in 1.16 ms at the median, where it took 0.90, and with 16 requests at once in 4.0 ms, where it took 3.4. With Redis, it takes 1.2 and 3.8 ms, before this change and after it. (Postgres 16.16, Redis 7.0.15 and the client on one machine with 4 cores, 2027-01-01.) So that database, and its pool of connections, are in the path of every signed-in request. Access tokens were meant to spare it that ([ADR 0008](0008-identity-module.md)), and a cache server still does.
- **A restart of Postgres costs every client one refresh**, and so does a failover, a crash and a restore. Nobody is signed out. A restart of Bento costs none, where it cost one before.
- **Two cases go unnoticed**, as with Redis: a machine that is put back to a snapshot of its memory, and a primary that was cut off, was replaced, and takes over again without a restart. An operator then empties the table while no instance runs ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)).
- **Whoever can change the database can take an entry off the list**, and the token works again until it expires, an hour at most. Bento signs the rows that give access ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)), but here it is a missing row that does, and nothing can sign that.
- A database role of its own for the instances needs `SELECT`, `INSERT`, `UPDATE` and `DELETE` on the table. The default privileges that the documents set give them.
- **While a deployment without a cache server replaces 0.5.0**, a sign-out on an old instance reaches no new one, and the other way round, as between two old ones before. A token that was signed out on an old one may work on a new one until it expires.
- **Moving the list** from Redis to Postgres, or back, still takes a stop of every instance, since each list lacks what the other one got ([run the image](../guides/run-the-image.md#3-run-it-in-kubernetes)).
- For a project's own code: `RevokedTokens` has a new method, `delete_expired`.
