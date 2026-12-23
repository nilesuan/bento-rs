# 0104. Run every module's cache server without cluster mode

- Status: accepted
- Date: 2026-12-23
- Amends [0012](0012-module-resources.md)

## Context

[ADR 0012](0012-module-resources.md) chose the Redis protocol for the `Cache` port because it "covers Redis, Valkey, ElastiCache and MemoryDB", and `.env.example`, the architecture and `RedisCache`'s doc comment named those four for every module's cache. But the client does not speak the Cluster protocol, which MemoryDB and some of ElastiCache's caches need. The redis crate is built without its `cluster` features, and returns `MOVED`, the reply that another node holds a key's hash slot, as an error, where a cluster client would ask that node.

[ADR 0038](0038-limit-attempts.md) rules cluster mode out for the identity module's cache server, whose commands name several keys ([KI-30](../product/known-issues.md#ki-30-the-identity-modules-cache-server-in-cluster-mode)). Each command of the `Cache` port names one key, and nothing said what the other modules' caches get in cluster mode ([#268](https://github.com/nilesuan/bento-rs/issues/268)). On 2026-12-23, against Redis 7.0.15, 20 users placed two orders each for each row below, with a server of its own for the identity module. Every order was accepted. Of the commands of orders' cache:

| Orders' cache server | `GET` refused | `SET` refused |
| --- | --- | --- |
| Without cluster mode, read directly or from a replica | 0 of 40 | 0 of 20 |
| In cluster mode, one shard | 0 of 40 | 0 of 20 |
| In cluster mode, one shard, read from its replica | 40 of 40 | 0 of 40 |
| In cluster mode, two shards | 22 of 40 | 22 of 31 |

Each refusal was a `MOVED`. An adapter that caches counts it as a miss, so a key that another shard holds is never cached, and costs each request two round trips for nothing. A replica in cluster mode serves no read at all. Since [ADR 0096](0096-pause-the-cache-only-when-its-server-does-not-answer.md), in no release yet, a refusal pauses nothing, and is logged at WARN once every 5 seconds at most. In 0.2.0 and earlier, each one also pauses that module's cache for 5 seconds, for every key: run the same way, 0.1.0 and 0.2.0 sent orders' cache nothing more after the first.

AWS's pages, read on 2026-12-23, say which of its services ask for a client that speaks the Cluster protocol: ElastiCache Serverless ([troubleshooting](https://docs.aws.amazon.com/AmazonElastiCache/latest/dg/wwe-troubleshooting.html)), and a node-based ElastiCache cluster with cluster mode enabled ([endpoints](https://docs.aws.amazon.com/AmazonElastiCache/latest/dg/Endpoints.html)). MemoryDB splits each cluster into 1 to 500 shards ([components](https://docs.aws.amazon.com/memorydb/latest/devguide/components.html)), behind one endpoint that speaks the Cluster protocol ([connecting](https://docs.aws.amazon.com/memorydb/latest/devguide/nodes-connecting.html)). No managed service was tried.

Alternatives:

- **Do nothing.** A project learns it from its logs, after it has deployed.
- **Support cluster mode:** the redis crate's cluster client behind a setting, a cluster in `docker-compose.yml` for the cache's contract, and hash tags in the identity module's keys. It is a feature of its own, and no project has asked for it.

## Decision

- **Every module's cache server runs without cluster mode**: `CACHE_URL`'s, each `<MODULE>_CACHE_URL`'s, and their replicas. That is Redis or Valkey, with or without replicas, or an ElastiCache node-based cluster with cluster mode disabled. The docs name no others.
- **MemoryDB, ElastiCache Serverless and a cluster of several shards are not supported.**
- **A cluster of one shard works for the `Cache` port alone**, and only through its primary, which holds every slot. Its replicas cannot be `CACHE_READ_URL`, a second shard would take keys away from it, and it cannot be the identity module's.

## Consequences

- An operator learns which servers work before deploying. A project whose cache server runs in cluster mode points `CACHE_URL` and `CACHE_READ_URL`, or a module's own `<MODULE>_CACHE_URL` and `<MODULE>_CACHE_READ_URL`, at a server without it. The caches fill again by themselves. Where that server also keeps the list of revoked tokens, the new one is set to `maxmemory-policy noeviction`, and the list moves as [run the image](../guides/run-the-image.md#3-run-it-in-kubernetes) says.
- Nothing checks the servers of the `Cache` port for cluster mode as `serve` starts. The WARN `the cache refused a command; …`, with `Moved`, shows it once a request uses the cache.
- This amends ADR 0012, whose reason for the Redis protocol holds for Redis, Valkey and ElastiCache with cluster mode disabled, and no longer for MemoryDB. No code changes.
- Supporting cluster mode later takes a new decision, which changes this one and ADR 0038's.
