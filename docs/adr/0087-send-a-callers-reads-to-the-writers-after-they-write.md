# 0087. Send a caller's reads to the writers for a few seconds after they write

- Status: accepted
- Date: 2026-12-23

## Context

Postgres adapters send writes, and the reads that must be current, to `writer()`, and lists to `reader()`, which is a replica when `DATABASE_READ_URL`, or a module's own `<MODULE>_DATABASE_READ_URL`, is set ([ADR 0012](0012-module-resources.md)). A replica lags behind its writer. So a customer who places an order, then lists their orders, may not find it, for as long as the replica lags: clients then retry or show an error, and support gets tickets for a delay that works as built. Issue #244 asks that a caller who has just written see their write in their next list, that other callers' reads still go to the replicas, and that nothing change without a replica.

Laravel sends a unit of work's reads to the writer once it has written, and its `PreventStaleDatabaseReads` middleware sends the same user's next requests to the writer for a short time while the replicas catch up. The server has no unit of work that spans requests, and runs as many instances behind a load balancer: what one instance learns of a write, the next request may not reach.

Options:

- **Read every list from the writer.** Correct, and it leaves the replicas idle.
- **Wait for the replica**, by comparing the writer's WAL position with the replica's before each list. It needs the position the caller's write reached, kept between requests, and a wait whose bound fails the list when the replica lags past it.
- **A window per caller.** After a request that may have written, keep its caller's id in a cache for a few seconds, and send that caller's reads to the writers while it is there. A request costs one read of the cache, and other callers keep the replicas.

## Decision

A window per caller, kept in the cache that every instance shares.

- **What counts as a write** is decided by the request, cheaply, and errs toward a write, since a window too many only sends one caller's reads to the writers for a few seconds. A request may have written when it came from a signed-in caller, a user or a service account, and has a method other than `GET`, `HEAD`, `OPTIONS` and `TRACE`, but for `POST /graphql`, which may have written when its document defines a mutation, whichever operation it names (`graphql::holds_mutation`). It opens the window unless it was refused (4xx): a use case authorizes and checks its input before it writes anything. A success opens it, and so does a server error (5xx), which may follow a write that stays. A GraphQL mutation that answers with errors still answers 200, and opens it. An anonymous caller, such as one signing up, has no id to keep a window under, and opens none.
- **A request that may write reads from the writers too**, before its window opens, so that what it reads once it has written shows the write, as the lists a mutation's answer may hold do. The operations batched with a mutation read from the writers as well, but a batch's operations run concurrently ([API contract](../product/api-contract.md#operational-endpoints)), so they may not see its write.
- **Where the window is kept:** in the cache, under `read-your-writes:<principal id>`, for `DATABASE_READ_YOUR_WRITES_SECS`, 5 seconds by default, named as the other database settings are; 0 turns it off. A later write opens it again for the whole window. The cache is the central server, `CACHE_URL`, read and written on its writer alone: its replica, `CACHE_READ_URL`, could miss a window just opened, which is the moment it matters. Without a cache server, each instance keeps the windows in its own memory, which suits one instance only. Without a replica, every read is already the writer's: the server keeps no windows and asks no cache, so nothing changes (`Resources::read_your_writes` is `None`).
- **How `reader()` learns about the caller:** `platform::database::reading_from_writer(future)` runs a future with a task-local value set, and `Database::reader()` answers the writer while it is. A middleware in `server`, on every route but the probes, asks about the caller's window before each request, runs the request within `reading_from_writer` while it is open, and opens it after each request that may have written. It runs inside the one that resolves the caller and the one that limits requests ([ADR 0084](0084-limit-requests-to-every-route.md)), so that a request past a limit asks the cache about no window; the GraphQL handler says when a `POST` held a mutation, with a marker in the response's extensions. Only `platform` and `server` change: no module's code, and no inner layer (rule 2).
- **When the cache cannot be read**, the caller's reads go to the writers, which are always current. When it cannot keep a window, that window is lost, and the caller's next lists may miss their write once the cache can be read. The two fail apart, since a server out of memory, or whose ACL allows only `GET`, answers the reads and refuses the windows. Each has a `WARN` as it starts, which says what callers get meanwhile and why, and an `INFO` as it ends; the failures in between are logged at `DEBUG`.

## Consequences

- With a replica, a signed-in caller's list right after their own write shows it, over REST and GraphQL, on any instance that shares `CACHE_URL`; other callers' lists still read the replicas, and may miss it for as long as they lag. `server/tests/read_your_writes.rs` shows both against a replica that never receives a write.
- Each request from a signed-in caller that does not write costs one `GET` on the cache, and each that may write one `SET`, wherever a module reads a replica. A cache outage moves every signed-in caller's reads to the writers until it ends, which the writers must be sized for.
- The window is a guess at the replicas' lag. A replica that lags longer than the window shows the caller a list without their write again once it closes: set it longer than the replicas lag. The window spans every module, so a caller who wrote to one module reads every module's writer for it.
- A window lasts only while the cache keeps it. One that the cache could not store, or that it evicts to free memory or loses in a restart or a failover, ends early, and the caller's lists read the replicas again. During a rollout, an instance of the previous release opens no window for the writes it serves, and reads none: its callers' lists read the replicas, as before.
- A request that runs out of time (503 `request.timeout`), or whose client closes the connection before the answer, opens no window, though what it wrote stays written.
- Background jobs and the commands open no window, and read as before: a job that writes and then lists reads a replica.
- A project that adds a route that only reads with a method other than `GET`, such as a search sent as a `POST`, opens its callers' windows with it, which costs only the writers' load.
