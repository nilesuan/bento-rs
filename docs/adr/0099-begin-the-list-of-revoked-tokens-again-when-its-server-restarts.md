# 0099. Begin the list of revoked tokens again when another run of its server answers

- Status: accepted
- Date: 2026-12-23
- Amends [0026](0026-revoke-access-tokens.md) and [0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)

## Context

The list of revoked access tokens in Redis refuses every token issued before it began, since it cannot tell which of those were revoked ([ADR 0026](0026-revoke-access-tokens.md)). One key, `identity:revoked:began`, says when that was, and never expires. ADR 0026 took a list that has the key for one that has all its entries: a server that lost its data, through a restart without persistence, a failover to a replica that lagged or a restore from a backup, would have lost the key too.

Only the first of those loses the key. Redis and Valkey save a snapshot of their data by default, an hour after one change, 5 minutes after 100 or a minute after 10,000, and keep no log of the writes since. A server that crashed loads its last snapshot as it starts: the key is in it, written long before, and the tokens revoked since are not. A backup and a replica that lagged hold the key in the same way. The list then went on as if it were complete, and each token whose entry was lost worked again until it expired, 15 minutes after it was issued by default and an hour at most: one signed out, one ended by a password reset, one bought with a revoked client secret, or a deleted user's. After a failover or a restore, an operator had to delete the key by hand ([RB-07](../product/runbook.md#rb-07-a-dependency-is-down)); after a crash, the known issues and the threat model said that there was nothing to do.

This is [GHSA-5jj8-683x-9c37](https://github.com/nilesuan/bento-rs/security/advisories/GHSA-5jj8-683x-9c37), which affects 0.2.0 and earlier. It was reproduced on 2026-12-23 on `2e40641`, with Redis 7.0.15 and its default settings: a token signed out after a snapshot got 401; once the Redis process was killed and started again, it got 200.

The options were:

1. have operators keep every write on disk, with `appendonly yes` and `appendfsync always`, or keep nothing, and set `docker-compose.yml` so. The list is safe only where someone did, `serve` cannot check it where the server refuses `CONFIG`, as ElastiCache does, and it helps after neither a failover nor a restore;
2. let `began` expire soon, and renew it while instances run: a snapshot younger than that still brings it back;
3. keep a mark that only a running process holds, such as a script in its script cache, which `EVALSHA` then misses: Redis before 7 saves that cache in its snapshots, and any client may empty it;
4. keep the revocations, or a count of them, in Postgres too: each check of a token would then need the database, which access tokens exist to spare it ([ADR 0008](0008-identity-module.md));
5. ask the server which run of it answers. Redis and Valkey draw a random `run_id` as their process starts, by which Sentinel tells that one restarted, and [`INFO`](https://redis.io/docs/latest/commands/info/) gives it.

The fifth needs nothing of an operator but leave to run `INFO`, and covers a restart, a failover and a restore alike.

## Decision

- **The list counts only on the run of its server that it began on.** A second key that never expires, `identity:revoked:run_id`, holds that run. Each check of a token reads both keys with the token's entries, `MGET`, and asks the server for its role and its run, `INFO replication` and `INFO server`, in one round trip on one connection (`RedisCache::command_with_run_id`).
  - `INFO server` goes last. Should a proxy move the connection to another server between them, the run named is the later one, and the list begins again rather than goes on.
  - They are two commands, since Redis before 7.0 takes one section at a time, and they go beside the `MGET`, not in a script: Redis Software and Redis Cloud do not let a script run `INFO`.
  - Each check asks, not each connection: the client reconnects by itself and does not say so, and a proxy keeps a connection open while the server behind it changes.
  - Only 40 hexadecimal digits, not all the same, name a run. A service that puts a fixed text there, such as a zero, would otherwise have the list go on for ever.
- **On another run, or without the key, the list begins again**, as a new one does. A Lua script writes both keys, unless another instance has begun the list on that run meanwhile, never moves `began` back, so that an instance whose clock is behind lets in no token that was refused before, and returns `began`, by which the token is judged. The instance that began the list logs a WARN.
- **A replica's answer is never used.** A primary that was demoted may keep its clients' connections open: it then refuses every write, so the list could never begin again there, and may hold less than the server that took over. So when a server says that it is a replica, or answers `READONLY` or `MASTERDOWN`, the client connects again, to the server that the URL names by then, and sends the request once more (`RedisConnection`). It does so for every command of every cache. If a replica answers again, that is no answer, and the cache pauses.
- **Where the server refuses to write the two keys, each instance begins the list for itself**, in its memory, until the list has begun on the server. One that has just taken over may refuse every write, as while it has fewer replicas than `min-replicas-to-write` asks for, or no memory left, and every request with a token would fail for as long. An instance's own start is as safe as a shared one: a token issued since can only have been revoked on this run, which has the entry, or refused it, and then the sign-out failed too. It holds for as long as the server's two keys stay as they were: once they change, the list has begun elsewhere meanwhile, on a server that this one was a replica of.
- **The list refuses a token for its age only once the second it began in is over**, a second later at most. The time in a token has whole seconds, so one issued in that second is refused too, and a client that refreshed at once would get a second 401, which many take for the end of the session. The list in memory does the same.
- **Where this server keeps the accounts, `serve` and `work` read the list as they start** (`RedisRevokedTokens::check_reads`): they send what the check of a token sends, for fresh ids, then run the script, which changes nothing in a list that goes on. They stop where the server refuses any of it, or its `INFO` names no `run_id`, with an error that names `IDENTITY_CACHE_URL` or `CACHE_URL`, never the URL, and says what the server answered; where it does not answer, or is a replica, they warn, and start, as for the scripts that they already run ([ADR 0074](0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md), [ADR 0096](0096-pause-the-cache-only-when-its-server-does-not-answer.md)). Behind an identity provider, nothing reads the list, and they do not ask.
- **`began` keeps its name and its form**, so that an instance of an earlier release still reads the list during a rollout, and after a rollback, and so that deleting it still begins the list again.

## Consequences

- A revoked token stays refused when the cache server crashes, restarts, fails over or is restored, whatever it kept, and nobody has to delete a key after any of these. The list needs no persistence.
- **Each of these costs every client one refresh**, a clean restart that lost nothing included, since the list cannot tell it from a crash: a token issued before gets one 401. Nobody is signed out. So does the first start of this release, once, on a list that an earlier one began. A restart or a deployment of the instances themselves does not. A client may have to refresh more than once in two cases: while the server refuses to write, once for each instance that it reaches; and when the server fails over in the moment between the reading and the script, which makes the list begin twice.
- **Breaking**, for a deployment with this server's own accounts, where the cache server:
  - refuses `INFO`, which Redis counts among its `@dangerous` commands, or `MGET`, or `EVAL`, `GET` and `SET` on the two keys, to the URL's user, or answers an `INFO` with no such `run_id`: `serve` and `work` no longer start there. Redis says that the `INFO` of Redis Software has other fields than its own, so try such a server before relying on it;
  - runs in cluster mode, which refuses a command on keys of several slots: each request with a token failed there with 500, and now `serve` and `work` stop as they start ([KI-30](../product/known-issues.md#ki-30-the-identity-modules-cache-server-in-cluster-mode)).
- Each request with a token still costs one round trip. Its answer is about 900 bytes longer, and the server spends about 9 µs on it, where it spent 1: 3.6 on `INFO replication` and 4.5 on `INFO server` (`commandstats` of Redis 7.0.15, on 2026-12-23).
- **What `run_id` does not show stays possible:**
  - an entry evicted while the server runs ([KI-20](../product/known-issues.md#known-issues));
  - older data put under a process that goes on, as when a virtual machine is put back to a snapshot of its memory;
  - a server that takes over again without having stopped, when its data does not say that the list began elsewhere meanwhile: the list moved to another and back, or the server was cut off, and copied nothing of its replacement's. Its keys name its own run, and what was revoked elsewhere meanwhile is missing. Moving the list keeps its steps, which delete `began` ([run the image](../guides/run-the-image.md#3-run-it-in-kubernetes)), and [RB-07](../product/runbook.md#rb-07-a-dependency-is-down) does the same after such a return;
  - two primaries at once: what an instance lists on one that was cut off, those on the new one do not see. `min-replicas-to-write` has the old one refuse writes soon after, and the sign-out then fails;
  - a token signed just before the list began again, by an instance whose clock is ahead of that of the one that began it: the clocks must agree, as ADR 0026 already assumes.
- The list is only as good as the `run_id`. A service that keeps the same one through a restart or a failover gets no protection from this, and one that names another at each `INFO` makes each check begin the list again and refuse every token. Neither can keep the list.
