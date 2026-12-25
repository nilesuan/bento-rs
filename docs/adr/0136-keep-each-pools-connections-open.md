# 0136. Keep each database pool's connections open in `serve` and `work`

- Status: accepted
- Date: 2026-12-25
- Amends [0113](0113-size-each-database-pool-and-run-behind-a-pooler.md): a pool of `serve` and `work` keeps connections open, all of them by default, where it kept none

## Context

A pool opened a connection when a request first needed one, and sqlx closed one that nobody had used for 10 minutes. So an instance that had just started, or that had little to do, held few. Opening a connection takes several round trips and the work of signing in, on the threads that serve requests. A flood that keeps those threads busy leaves no time for it, and the requests that wait for a connection fail after 5 seconds, with 500 and `pool timed out while waiting for an open connection` in the log ([KI-46](../product/known-issues.md#known-issues), [#381](https://github.com/nilesuan/bento-rs/issues/381)).

On 2026-12-25, a release build of `75e1109`, `main`, with a quarter of a core, was flooded by one address with sign-ins past its limit, over 1,000 connections for 15 seconds, while a signed-in user asked for their own account 10 times a second and twenty other people signed in. Its pool held 3 of its 10 connections as the flood began. In three runs, 13, 11 and 15 of the user's 140 or 141 requests failed, and 9, 9 and 8 of the 71 sign-ins, with 29, 27 and 30 such errors in the log. All failed in the first 3 seconds.

What sqlx 0.9.1 does, as its source reads:

- **A minimum opens nothing in a pool made with `connect_lazy_with`**, as each of ours is. Its maintenance task, which runs every 10 minutes, opens connections up to the minimum only right after it has closed one for being idle or old. `connect_with` opens the minimum, one after another, before it returns.
- **Once a pool holds its minimum, sqlx opens one in place of each that it closes**: one idle for 10 minutes or 30 minutes old, or one that a request gave back broken.
- **It sees nothing of a connection that Postgres ends while it waits in the pool**, as when Postgres restarts or fails over, or an administrator ends it. The connection still counts, until a request takes it, finds it broken, and opens another in its place, or until it has been idle for 10 minutes. A connection that sqlx was opening for a request that gave up waiting is gone, with none in its place. A connection that it fails to open is logged at DEBUG only.

## Decision

- **Each pool has a minimum beside its size**: `DATABASE_MIN_CONNECTIONS`, `DATABASE_READ_MIN_CONNECTIONS`, `<MODULE>_DATABASE_MIN_CONNECTIONS` and `<MODULE>_DATABASE_READ_MIN_CONNECTIONS`, with `MIN_CONNECTIONS` in place of `URL`, inherited as the sizes are. By default it is the pool's size: a pool keeps all its connections open. `0` keeps none open, as before.
- **The configuration refuses** a minimum larger than its pool's size, a minimum for a URL that is not set, and two minimums for one URL, with an error that names the variables, as it refuses sizes.
- **`serve` and `work` open each pool's minimum as they start**: after the checks of each database and the migrations, and before they answer anything, so before readiness first says yes. They open one connection after another, each within the 5 seconds that a request waits for one. Where Postgres takes no more connections, or does not answer, the command stops, with an error that names the pool's variable, says how many it opened, and names the setting. A database that does not answer as the command starts stops it as before, at the first check, with the same error.
- **They keep the minimum open while they run.** Every 5 seconds, for each pool that is not in use and holds no more than its minimum, the server asks each idle connection for an answer, as sqlx does before it lends one. It closes each that gives none within 5 seconds, and sqlx opens others in their place. Then it opens what is missing, one after another. Since the pool lends an idle connection before it opens one, it holds the idle ones only until the next has started to open, which takes no waiting: requests take them while it opens, however long that takes, rather than open their own, which would fail where Postgres takes no more, or where a flood leaves no time. The first time that a pool cannot, it logs a WARN, and an INFO once the pool holds them again. A pool in use is left to its requests, which open and test what they take; one that holds more than its minimum, to sqlx, which closes what nobody uses.
- **The other commands open connections as a query needs them**, and keep none: they do their work and end.

`framework/src/commands.rs` chooses which commands keep connections open. `Resources::open_minimums` and `Resources::keep_minimums`, in `shared/platform/src/resources.rs`, call `open_minimum` and `keep_minimum`, in `shared/platform/src/database.rs`, for each pool. The checks that each command makes of a database as it starts take connections of their own, so that a pool opens none in their place.

### After Postgres restarts or fails over

Each idle connection is then broken. Within 5 seconds, the server finds them, closes them, and opens others, as soon as Postgres takes connections: a pool holds its minimum again before anyone asks. Where the URL names an address that moves to the new primary, such as a managed service's endpoint, that is the new primary. While Postgres takes none, a WARN says so for each pool, and readiness fails, as before. A request that comes first takes a broken connection, finds it broken as sqlx tests it, and opens another, as before: in a flood, that request can still fail after 5 seconds.

## Alternatives

- **sqlx's `connect_with`**, which opens the minimum itself. It opens them before the checks that each command makes, so a database that does not answer would stop the start with sqlx's own error, which names no variable, in place of today's. And it would not keep them open afterwards.
- **No idle timeout and no lifetime**, so that sqlx's maintenance opens the minimum at once. It opens them in a task of its own, maybe after readiness has said yes, and connections would never be replaced, not even after Postgres ended them.
- **A smaller default, such as 2 or 3.** On `75e1109`, a pool that held 3 failed requests as above: what a flood needs is all that the pool may hold. A deployment that does not want to hold them all sets a smaller minimum, or 0.
- **Open the connections after readiness says yes**, in the background. An instance would then take requests with a pool that is still empty.
- **A keeper that tops the pool up while it is in use.** It would take connections that requests wait for, or open ones that they would open anyway.

## Consequences

- **The flood above fails nothing.** On the fix, in three runs as above, the pool held 10 connections as the flood began, and none of the user's 141 requests failed in any run, nor any of the 71 sign-ins, with no such error in the log. The flood still slows everyone: the user's median wait was 5.4 to 5.6 seconds. A limit in front of the server is still what stops a flood.
- **Each instance holds its pools' minimums open all the time**: with the defaults, 10 connections for each distinct URL, in each `serve` and `work`, at night too. Postgres keeps a process for each. Section 4 of [Run the image](../guides/run-the-image.md#4-count-the-databases-connections) counted them as what may be open, which is now what is open.
- **Instances that together need more than Postgres takes now stop as they start**, where they failed requests under load. A rollout that starts new instances before the old ones end needs room for both.
- **Behind a pooler in transaction mode, the connections that stay open are the pooler's clients.** In session mode, each holds one of the pooler's connections to Postgres for good, so session mode saves nothing.
- **A database that sleeps while no client is connected**, as some serverless ones do, never sleeps while an instance runs: set the minimum to 0 there.
- **An idle pool costs Postgres two round trips for each connection every 5 seconds**: the question, and sqlx's own as it takes the connection back. Since a pool's connections are never idle for 10 minutes, sqlx closes them only at 30 minutes old, and opens others in their place.
- **A start opens its connections one after another.** Each takes a few milliseconds where Postgres is near, more where it is far or signs in with TLS.
- `Resources::new` and `Resources::connect` take an `Opening`, and `platform::database::pool` a minimum: a project's code that calls them changes.
