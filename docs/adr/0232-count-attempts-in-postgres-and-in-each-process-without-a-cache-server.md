# 0232. Count attempts in Postgres, and in each process too, where there is no cache server

- Status: accepted
- Date: 2027-01-01
- Amends [0038](0038-limit-attempts.md): without a cache server, attempts are counted in the identity module's database, by every instance together, no longer in each process alone. More than one instance no longer requires a cache server for them
- Amends [0039](0039-delete-rows-past-their-retention-period.md): the hourly sweep also deletes the counts whose window has ended

## Context

Signing in, signing up, changing a password, and asking for an email or a token are limited per address and per account ([ADR 0038](0038-limit-attempts.md)). Without a cache server, each process counted for itself, so a second instance gave everyone who guesses passwords every limit once more, and each restart forgot the counts.

[ADR 0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md) puts the list of revoked tokens into Postgres where there is no cache server, and the counts can go there too. What ADR 0038 asks of them stays: an attempt counts against all of its keys or none, two at the same moment never pass a limit together, a refused one counts nowhere, and when the counts cannot be had, the flow fails.

Two things are different in Postgres:

- **An attempt holds a connection** of the pool that the module's other requests use, and attempts at one key wait for each other. A flood at one account must not take the pool.
- **Whoever can change the database can delete the counts**, as fast as they come, and then guess without a limit. With Redis, that took access to Redis.

The options for the second were:

1. **Sign the counts**, as the rows that give access are ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)). A signature shows a changed row, not one that is gone.
2. **Accept it.** Such a person reads no password there, only its hash, and guessing through the API would be their best way in.
3. **Count in each process as well.** The most that a key ever gets is then the limit for each instance, as before.

## Decision

**Where the identity module has no cache server, the counts are an unlogged table in its database**, `identity.attempt_counts`: a row for each key, with how many attempts there were and when its window ends. The key is the keyed hash that ADR 0038 describes, so the table holds no address and no email. The adapter is `PgAttemptLimiter`. One instance alone uses it too. With `CACHE_URL` or `IDENTITY_CACHE_URL`, nothing changes.

**One transaction counts an attempt against all of its keys**, in one order, and is undone if one of them had its most already. The rows stay locked until then.

**Each process also counts the attempts that it allows**, in its memory, and an attempt passes only if both counts allow it.

**A key that is full costs the database nothing.** The process remembers what the table refused, and refuses the key itself until its window ends.

**When Postgres does not answer, the flow fails**, after 5 seconds at most, and the attempt is not allowed.

**`serve` and `work` try the table as they start**, where a limit on attempts is on, and stop if they may not write to it. The hourly sweep deletes the rows whose window has ended.

**The limits on requests stay in each process** without a cache server: `APP_RATE_LIMIT_PER_PRINCIPAL`, `APP_RATE_LIMIT_PER_ADDRESS`, and those that a route declares. Every request would otherwise write to the database. This is [KI-96](../product/known-issues.md#known-issues).

## Consequences

- Two instances need nothing but Postgres to count guesses together, and a restart of an instance forgets none.
- **A limited flow costs one short transaction more**: three round trips, and no wait for the disk. Each of these flows already reads or writes the database.
- **A crash of Postgres, or a failover, forgets the counts in the table.** Those in each process stay, so a key gets at most its limit once more for each instance. Aurora keeps the table.
- A process remembers at most 200,000 counts, of 65 to 130 bytes each. Past that, it forgets them all, and goes by the table alone until it has counted again.
- A database role of its own for the instances needs `SELECT`, `INSERT`, `UPDATE` and `DELETE` on the table, as for the list of revoked tokens.
- For a project's own code: `AttemptLimiter` has a new method, `delete_ended`.
