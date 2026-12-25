# 0136. Keep each database pool's connections open in `serve`

- Status: accepted
- Date: 2026-12-25
- Amends [0113](0113-size-each-database-pool-and-run-behind-a-pooler.md): a pool of `serve` keeps connections open, all of them by default, where it kept none

## Context

A pool opened a connection when a request first needed one, and sqlx closed one that nobody had used for 10 minutes. So an instance that had just started, or that had little to do, held few. Opening a connection takes several round trips and the work of signing in, on the threads that serve requests. A flood that keeps those threads busy leaves no time for it, and the requests that wait for a connection fail after 5 seconds, with 500 and `pool timed out while waiting for an open connection` in the log ([KI-46](../product/known-issues.md#known-issues), [#381](https://github.com/nilesuan/bento-rs/issues/381)).

On 2026-12-25, a release build of `75e1109`, `main`, with a quarter of a core, was flooded by one address with sign-ins past its limit, over 1,000 connections for 15 seconds, while a signed-in user asked for their own account 10 times a second and twenty other people signed in. Its pool held 3 of its 10 connections as the flood began. In three runs, 13, 11 and 15 of the user's 140 or 141 requests failed, and 9, 9 and 8 of the 71 sign-ins, with 29, 27 and 30 such errors in the log. All failed in the first 3 seconds.

What sqlx 0.9.1 does, as its source reads (`sqlx-core/src/pool/inner.rs` and `connection.rs`):

- **A minimum opens nothing in a pool made with `connect_lazy_with`**, as each of ours is. Its maintenance task opens connections up to the minimum only right after it has closed one for being idle or old. `connect_with` opens the minimum, one after another, before it returns.
- **With a minimum, each connection that sqlx closes starts a task that opens others up to it**: one closed on purpose, one given back broken, one too old as it comes back. Each task has 5 minutes. While Postgres refuses connections, or answers that it is starting or takes no more, it tries again, asleep between tries for 10 milliseconds at first, twice as long each time, up to a minute. It holds a place of the pool all along, and logs at `DEBUG` only.
- **It sees nothing of a connection that Postgres ends while it waits in the pool**, as when Postgres restarts or fails over, or an administrator ends it, nor of one that the network no longer carries. The connection still counts until a request takes it. sqlx then asks it for an answer, and opens another in its place where it gets an error; where the network carries nothing, the request waits for the answer until it gives up, after 5 seconds.
- **It asks a connection that it is given back for an answer too, with no time limit**, and the connection holds its place until then: where the network carries nothing, until the operating system gives up on it.
- **It closes each connection that has lived for 30 minutes** as it is given back, or when its maintenance task next looks at the idle ones, and, unless told otherwise, each that nobody used for 10 minutes.

The first version of this change gave sqlx the minimum, and a task closed the idle connections that did not answer, for sqlx to open others. Its review measured it on a debug build of `serve`: after Postgres had refused connections for 30 seconds, sqlx's tasks held every place of the pool, and readiness first answered 12.9 seconds after Postgres took connections again; after 100 seconds, 43.9 seconds. Nothing was logged above `DEBUG`. In a partition, the task asked one connection after another, each for 5 seconds, and one pool after another: it found 10 broken connections 52.5 seconds after the partition began.

## Decision

- **Each pool has a minimum beside its size**: `DATABASE_MIN_CONNECTIONS`, `DATABASE_READ_MIN_CONNECTIONS`, `<MODULE>_DATABASE_MIN_CONNECTIONS` and `<MODULE>_DATABASE_READ_MIN_CONNECTIONS`, with `MIN_CONNECTIONS` in place of `URL`, inherited as the sizes are. By default it is the pool's size: a pool keeps all its connections open. `0` keeps none open, as before.
- **The configuration refuses** a minimum larger than its pool's size, a minimum for a URL that is not set, and two minimums for one URL, with an error that names the variables, as it refuses sizes.
- **Only `serve` keeps connections open.** It opens each pool's minimum as it starts: after the checks of each database and the migrations, and before it answers anything, so before readiness first says yes. It opens one connection after another, each within the 5 seconds that a request waits for one. Where Postgres takes no more connections, or does not answer, the command stops, with an error that names the pool's variable, says how many it opened, and names the setting. A database that does not answer as the command starts stops it as before, at the first check, with the same error. Where `serve` runs the workers (`APP_RUN_WORKERS`), they share its pools, so its jobs take the connections that it keeps open, as its requests do.
- **`work` and the one-off commands open a connection as a query first needs one**, and keep none, as before. A flood of requests never reaches `work`, and a job that fails for want of a connection is tried again, so it would hold connections open, each a process of Postgres's, for nothing.
- **The server keeps each pool's minimum itself; sqlx's own stays 0**, so that no task of sqlx's holds a place of the pool. The minimum is kept beside the pool. A task for each pool, so that a pool that Postgres or the network holds up holds up no other, does this every 5 seconds:
  - **While nobody uses the pool, it asks each idle connection for an answer**, as sqlx does before it lends one, all at once, and closes those that give none within 5 seconds, the time that a request waits for a connection. It logs at `INFO` how many it closed. A pool in use is not asked: its requests take its idle connections in turn, and sqlx asks each before it lends it.
  - **Then it opens what is missing, whether the pool is in use or not**, one connection after another, each within 5 seconds, and lends each as soon as it is open. Since the pool lends an idle connection before it opens one, it holds the idle ones only until the next has started to open, which takes no waiting: requests take them while it opens, however long that takes, rather than open their own, which would fail where Postgres takes no more, or where a flood leaves no time. The first that does not open ends the pass. Within its 5 seconds, sqlx tries again where Postgres refuses it. So while Postgres takes no connections, the pass holds one place of the pool, for 5 seconds at most, and leaves the others to requests.
  - **The first pass that cannot open what is missing logs a `WARN`**, with sqlx's error; the next ones log at `DEBUG`. The first pass that holds the minimum again, once none has failed for 5 seconds, logs an `INFO`.
- **A pool that keeps a minimum closes no connection for being idle**: its question counts as use where the pool is quiet, and where requests keep the pool in use, sqlx would close those that they leave idle for 10 minutes, for the server to open again. So connections that a burst opens above a minimum smaller than the size stay until they have lived 30 minutes.

`framework/src/commands.rs` chooses which commands keep connections open. `Resources::open_minimums` and `Resources::keep_minimums`, in `shared/platform/src/resources.rs`, call `open_minimum` and `close_unanswering`, in `shared/platform/src/database.rs`, for each pool. The checks that each command makes of a database as it starts take connections of their own, so that a pool neither gains one that they opened nor loses one that it keeps open.

### After Postgres restarts, fails over or refuses connections

Each idle connection is then broken. Within 10 seconds, the server finds them: the next pass, within 5 seconds, gets an error at once where Postgres ended them, and no answer within 5 seconds where the network carries nothing. It closes them, logs an `INFO`, tries to open others, and logs a `WARN` for each pool that it cannot fill. While Postgres takes no connections, readiness fails, as before. Once Postgres takes them again, a request, or readiness, opens a connection of its own at once, and the pool holds its minimum again within about 5 seconds, at the next pass, or sooner where a pass is already trying again, which the `INFO` that follows says. Where the URL names an address that moves to the new primary, such as a managed service's endpoint, that is the new primary.

Measured on 2026-12-25 on a debug build of `serve` at `5be0c38`, with a pool of 10, against the first version at `844e7e1`, with the review's scripts: a proxy in front of Postgres that refused connections, or carried nothing, and Postgres refusing the database's connections (`CONNECTION LIMIT 0`, its sessions ended).

| Outage | Readiness first answered after Postgres took connections again: before | now | 10 connections open again, now | `WARN`s, before and now |
|---|---|---|---|---|
| Refused at the proxy, 30 s | 12.9 s | 0.11 s | 2.4 s | 0, 1 |
| Refused at the proxy, 100 s | 43.9 s | 0.11 s | 2.4 s | 0, 1 |
| Refused at the proxy, 60 s, readiness asked every 10 s | 0.09 s, 10 open after 30.0 s | 0.12 s | 1.3 s | 0, 1 |
| Refused by Postgres alone, 30 s | 14.3 s | 0.11 s | 3.6 s | 0, 1 |
| Nothing carried, 60 s | 0.07 s | 0.10 s | 0.67 s | 0, 1 |

In the last run, the broken connections were found 7.6 seconds after the proxy stopped carrying anything, against 52.5 seconds before. A request that comes before the pass takes a broken connection: where Postgres ended it, sqlx gets an error and opens another; where the network carries nothing, the request waits 5 seconds and fails, as it would without this change.

### Every 30 minutes

The connections of a pool are opened together as `serve` starts, and every instance's too where they start together, so they reach sqlx's 30 minutes together. In the next pass, while the pool is quiet, they answer, and sqlx closes each as it is given back; the same pass opens others in their place, one after another, a few milliseconds each where Postgres is near. A request in between finds no idle connection and opens one of its own. Where the pool is in use, sqlx closes each as a request gives it back, and the next pass opens what is missing. `one_pass_replaces_the_connections_that_have_lived_their_time` shows it, with a lifetime of a second. The lifetimes are not spread out: sqlx gives every connection of a pool the same, and shows no connection's age.

## Alternatives

- **sqlx's `connect_with`**, which opens the minimum itself. It opens them before the checks that each command makes, so a database that does not answer would stop the start with sqlx's own error, which names no variable, in place of today's. And it would not keep them open afterwards.
- **sqlx's own minimum, with a task that closes the connections that do not answer**, as the first version did. sqlx's tasks then held the pool's places through an outage, and the pool answered nothing for up to a minute after it, as above.
- **No idle timeout and no lifetime**, so that sqlx's maintenance opens its minimum at once. It opens them in a task of its own, maybe after readiness has said yes, holds places of the pool while Postgres refuses them, and connections would never be replaced.
- **A smaller default, such as 2 or 3.** On `75e1109`, a pool that held 3 failed requests as above: what a flood needs is all that the pool may hold. A deployment that does not want to hold them all sets a smaller minimum, or 0.
- **Open the connections after readiness says yes**, in the background. An instance would then take requests with a pool that is still empty.
- **Keep connections open in `work` too**, as the first version did. It doubles the connections that stay open where a Deployment runs `work`, for jobs that are tried again anyway.
- **Ask the idle connections of a pool in use too.** Where the network carries nothing, it would hold, for 5 seconds, connections that requests wait for, and sqlx asks each before it lends it anyway.
- **Ask one connection after another, and keep one pool after another**, as the first version did. A partition then took 5 seconds for each idle connection to find, and held up every other pool meanwhile.

## Consequences

- **The flood above fails nothing.** At `5be0c38`, in three runs as above, the pool held 10 connections as the flood began, and none of the user's 140 requests failed in any run, nor any of the 71 sign-ins, with no `pool timed out` in the log. The flood still slows everyone: the user's median wait was 5.5 to 6.7 seconds. A limit in front of the server is still what stops a flood.
- **Each `serve` holds its pools' minimums open all the time**: with the defaults, 10 connections for each distinct URL, at night too. Postgres keeps a process for each. Section 4 of [Run the image](../guides/run-the-image.md#4-count-the-databases-connections) counted them as what may be open, which is now what is open for `serve`.
- **Instances of `serve` that together need more than Postgres takes now stop as they start**, where they failed requests under load. A rollout that starts new instances before the old ones end needs room for both.
- **Behind a pooler in transaction mode, the connections that stay open are the pooler's clients.** In session mode, each holds one of the pooler's connections to Postgres for good, so session mode saves nothing.
- **A database that sleeps while no client is connected**, as some serverless ones do, never sleeps while an instance of `serve` runs: set the minimum to 0 there.
- **A quiet pool costs Postgres two round trips for each connection every 5 seconds**: the question, and sqlx's own as it takes the connection back. A pool in use costs none.
- **While Postgres takes no connections**, each pool's task holds one of its places for 5 seconds of every 10 or so, and logs one `WARN`.
- **A start opens its connections one after another.** Each takes a few milliseconds where Postgres is near, more where it is far or signs in with TLS, up to 5 seconds where it is slow: a `startupProbe` gives a start that time ([Run the image](../guides/run-the-image.md#3-run-it-in-kubernetes)).
- `Resources::new` and `Resources::connect` take an `Opening`, `platform::database::pool` and `platform::database::open_minimum` a minimum, and `platform::database::close_unanswering` is new: a project's code that calls them changes.
