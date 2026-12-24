# 0132. Check whether a token is revoked over a connection and a thread of its own

- Status: accepted
- Date: 2026-12-24
- Amends [0012](0012-module-resources.md) and [0084](0084-limit-requests-to-every-route.md)

## Context

With this server's own accounts and a cache server, each request with an access token first asks that server whether the token is revoked, and fails without the answer ([ADR 0026](0026-revoke-access-tokens.md)). When one answer does not come within 500 ms, the list of revoked tokens is paused, and each request with a token fails with 500 for the next 5 seconds ([ADR 0012](0012-module-resources.md)). That is meant for a cache server that is down.

The question went over the connection that the modules' caches share, which lives on the threads that serve requests. There, a command takes a few turns: one to be sent, others for its answer to be read and to reach the request that waits for it. Before each turn, it waits for whatever else is ready to run. A flood keeps a great many requests ready, even where each is refused or asks for a path that does not exist. Once a few turns take over 500 ms, the answer counts as none, though the cache server gave it at once. [ADR 0084](0084-limit-requests-to-every-route.md) gave what counts attempts and requests a thread of its own for this reason, and left the list where it was.

On every connection, even on that thread, a command also waited for its place on the threads that serve requests. At most 256 are under way at once, and the others stand in line, for 2 seconds at most ([ADR 0084](0084-limit-requests-to-every-route.md)). When one was answered, its place stayed empty until those threads came round to the next in line.

Measured on 2026-12-24, with Redis 7.0.15, PostgreSQL 16 and the flood on the same machine, the flood and Redis on cores that the server did not use. One address, without signing in, sent all it could, while someone who was signed in asked for their own account, `GET /api/v1/users/me`, once a second in the first flood and ten times in the others. The server had all of its database connections open before. This is how many of their requests failed, each with 500:

| The server's cores | The flood | Release 0.2.0 | `main` at `c095f6c` | With this decision |
| --- | --- | --- | --- | --- |
| A quarter of one | Sign-ins past the limit, over 1,000 connections, for 25 s | 21 of 25 | 23 of 25 | 0 of 25 |
| A quarter of one | A path that does not exist, over 1,000 connections, for 15 s | 99 of 140 | 82 of 140 | 0 of 140 |
| Two | The same path, over 10,000 connections, for 15 s, with `APP_MAX_CONNECTIONS=20000` | 135 of 143 | 128 of 143 | 0 of 143 |

An instance serves 1,024 connections at once by default, so the first two floods take no more than one address may open.

Alternatives:

- **Refuse from memory an address that is past its limit on sign-ins**, as the limits on requests do, so that its flood costs no command. Measured, that helped nobody else: the flood for a path that does not exist costs no command either.
- **Move the connection alone, and leave the line where it was.** It was enough for the three floods above, whose requests ask the list nothing. The requests of a flood that carries a token stand in the same line as everyone else's. With the token of a user who had signed out, over 10,000 connections on a quarter of a core, with `APP_MAX_CONNECTIONS=20000`, 76 of 142 and 79 of 146 of the signed-in user's requests got no place within 2 seconds, and failed, in two runs of three. In the third, none did.
- **Put every connection to a cache server on that thread.** A cached value that comes late counts as a miss, which fails nothing, and each cached read would pay for the way there and back.
- **Give the answer more than 500 ms.** Each request with a token would wait that much longer when the cache server is down, and a larger flood would still exceed it.
- **Work on fewer requests at once, or serve them on a runtime of their own.** Slow requests would hold the places that others need. Which requests to drop is for what stands in front of the server, which can tell their senders apart before they cost anything here.

## Decision

`ModuleResources::cache_server`, through which a module keeps on its cache server what is not a cache, has a connection that nothing else uses, on the thread `caches-apart`, which serves no requests (`redis_connection_apart`). The identity module's list of revoked tokens is the only thing that uses it today. Each `Resources::cache_server_apart` still gives one more such connection, with a pause of its own, for what sends far more commands than the module does: the counts of attempts and of requests, and the question of whether the list has begun.

The modules' caches keep the connection that they share, on the threads that serve requests.

On every connection, a command stands in line where the connection lives, not where the request that asked for it is served (`RedisCache::answer`). So on `caches-apart`, a place that comes free goes to the next in line at once, however busy the server is. As before, a command leaves the line when nobody waits for its answer any more, and once it is sent, it runs to its end.

## Consequences

- A flood that keeps the server busy no longer fails the requests of those who are signed in for want of the list's answer. It still slows them: in the three floods above, their answers took 6.4, 1.7 and 1.8 seconds at the median. Stopping a flood is still for a limit in front of the server.
- A request that waits longer than 5 seconds for a database connection still fails, and a busy server takes long to open one. In the first flood, with ten requests a second, and 3 of the 10 connections open as it began, 14 of 140 failed so, all in its first two seconds.
- A request with a token takes 0.2 to 0.4 ms longer: on two cores, one at a time, 1.3 to 1.7 ms on average before, and 1.7 to 1.9 ms after, in four runs of each. With 64 at a time, the server answered as many as before, 3,100 to 3,600 a second.
- A flood whose requests carry a token, even one that is refused, now keeps that thread busy too, as one does whose requests are counted. At most 256 commands are under way at once on each connection ([ADR 0084](0084-limit-requests-to-every-route.md)), which bounds how long another waits there. On a quarter of a core, neither failed a request of the signed-in user for want of the list's answer, over 1,000 connections, nor did the flood with a refused token over 10,000. But in that one, over 1,000 connections, they waited longer than before: 1.0 s at the median instead of 0.5 s, and on four cores 0.10 s instead of 0.07 s.
- Each process that checks tokens, or lists them as revoked, holds one more connection to the identity module's cache server, made on first use.
- What a module of a project's own sends through its `cache_server` moves to that thread too. Something new that fails a request when it comes late belongs there, not in the cache.
