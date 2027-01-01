# 0012. Connect every module to the central database and cache, unless it has its own

- Status: accepted
- Date: 2026-12-04
- Amended by [0042](0042-erase-a-user-in-every-module.md): users can be deleted, so the cache of customers that exist, the example below, can keep a deleted user as a customer until the entry expires, within ten minutes
- Amended by [0084](0084-limit-requests-to-every-route.md): `serve` counts attempts, and requests once a limit on them is on, over connections of their own to the identity module's cache server, and asks whether the list of revoked tokens has begun, before it issues an access token, over another, so that a flood of any of these holds up no other command (`Resources::cache_server_apart`)
- Amended by [0096](0096-pause-the-cache-only-when-its-server-does-not-answer.md): only a command that gets no answer pauses a cache server; one that the server refuses, such as an ACL's `NOPERM`, fails alone, and is logged at WARN once every 5 seconds at most
- Amended by [0104](0104-run-every-modules-cache-server-without-cluster-mode.md): every module's cache server runs without cluster mode, so MemoryDB, which the alternatives below name, is not supported, nor is ElastiCache Serverless or a cluster of several shards
- Amended by [0113](0113-size-each-database-pool-and-run-behind-a-pooler.md): each variable that names a database gets one that sizes its pool, where the consequences below give every pool one size
- Amended by [0132](0132-check-tokens-over-a-connection-and-a-thread-of-their-own.md): what a module keeps on its cache server that is not a cache, such as the list of revoked tokens, goes over a connection of its own, not the one that the modules' caches share
- Amended by [0135](0135-have-a-remote-postgres-prove-who-it-is.md): a database server on another machine must prove over TLS who it is, unless its URL or `PGSSLMODE` says otherwise
- Amended by [0213](0213-ask-postgres-for-a-post-quantum-key-exchange.md): Bento has one provider for rustls, aws-lc-rs, and the server still installs it at startup, since a project's crate may bring a second one
- Amended by [0220](0220-keep-each-tenants-rows-apart.md): a `Database` gives adapters an executor of its own in place of sqlx's pool, and once tenants are on, a module's cache keeps each tenant's entries apart

## Context

Every module kept its schema in one database, through one pool, and nothing cached. Systems outgrow that unevenly: one module needs a database of its own (for load, isolation or compliance), reads need a replica, and some lookups are worth caching. Modules already own their schemas and never join across them ([ADR 0005](0005-postgres-schema-per-module.md)), so a module's data can live anywhere. Only the wiring assumed one pool.

What was wanted: a central database and cache by default, each with a read-write endpoint and a read-only one, and the option for any module to have its own database, cache or other services.

Alternatives:

- **Every module configured on its own, with no central default.** Every deployment would then need six database URLs.
- **A configuration file for resources.** It could say more, but everything else is configured from the environment, the twelve-factor way. Variables named after the module cover the need: `FILES_DATABASE_URL`.
- **Send every read to the replica.** That breaks read-your-writes: a user would not see the order they just placed, and the authorizer could read roles from before a change. So each adapter chooses, query by query.
- **A cache port in the kernel**, for use cases to call. But caching is an adapter's concern: wrapping a port keeps use cases unaware of it. A use case that needs something like a rate limit gets a port of its own, which an adapter can implement over the cache.
- **memcached.** It has no replicas and a different protocol. The Redis protocol covers Redis, Valkey, ElastiCache and MemoryDB. A memcached adapter can be added behind the same port.

## Decision

- **Configuration** (`platform::config`): `DATABASE_URL` and `DATABASE_READ_URL` for the central database and its replica, and `CACHE_URL` and `CACHE_READ_URL` for the central cache and its replica. Any module can override any of these with `<MODULE>_DATABASE_URL`, `<MODULE>_DATABASE_READ_URL`, `<MODULE>_CACHE_URL` and `<MODULE>_CACHE_READ_URL`. A module with its own database reads from that database or from its own replica, never from the central replica. A replica without a cache to copy is a configuration error.
- **`platform::resources::Resources`** builds one Postgres pool per distinct URL and one Redis connection per distinct URL, whichever variables name them, and gives each module a `ModuleResources { database, cache }`. `server::migrations()` names every module, and runs each module's migrations on its own database.
- **`platform::database::Database`** is what Postgres adapters take: a `writer()` and a `reader()`. Lists (of users, orders and files) read from the reader. Everything else, including what the authorizer reads and every read made before a write, uses the writer. The contract suites give each Postgres adapter a read-only reader (`platform::testing::with_read_only_reader`), so a write sent to it fails the suite.
- **`platform::cache::Cache`** is a port: get, set with a time to live, delete. Its implementations are `MemoryCache` (per process, bounded, used without `CACHE_URL`) and `RedisCache`. Both pass one contract suite, the Redis one against Valkey. `Namespaced` puts the module's name in front of every key on a shared server.
- **A cache never makes a request fail, nor slow.** A Redis command has 500 ms, reconnecting included. After a failure, the cache is skipped for 5 s; then one command tries it, and the others are skipped until it answers. The outage is logged when it starts and when it ends. Adapters treat a cache error as a miss. Startup and `/health/ready` require the databases. An unreachable cache is only logged, so a cache outage cannot stop instances from starting or take them out of service.
- **An example to copy:** orders' `CachedCustomerDirectory` remembers which customers exist, which cannot go stale because users are never deleted. It passes the same contract as the directory it wraps.
- The server installs aws-lc-rs as rustls's process-wide provider at startup. The Redis client asks for the default, which rustls cannot choose while two providers are compiled in ([ADR 0011](0011-file-storage.md)).

## Consequences

- Moving a module to its own database means setting `<MODULE>_DATABASE_URL` and migrating; no code changes. Moving the data that is already there is the operator's job: `pg_dump --schema=<module>`.
- Each distinct URL has its own pool of `DATABASE_MAX_CONNECTIONS`, so a replica or a module's own database adds connections. Pool sizes per module are not configurable yet.
- When the replica lags, a list can miss a row written a moment before.
- Without `CACHE_URL`, every instance caches for itself, so cache only what is safe to differ between instances for its time to live. With it, instances share entries. A cache replica can lag too, which costs misses, not wrong answers, for entries that cannot go stale.
- A Redis outage costs the commands in flight when it starts up to 500 ms each, then one command every 5 s, and the others nothing.
- Every module now depends on `platform` through its infrastructure crate. That is allowed: infrastructure may use platform.
- Development and CI run Valkey, the BSD-licensed fork of Redis maintained under the Linux Foundation. The client and URLs are the same for Redis.
