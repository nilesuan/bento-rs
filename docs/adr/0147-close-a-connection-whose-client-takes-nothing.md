# 0147. Close a connection whose client takes nothing of its answer

- Status: accepted
- Date: 2026-12-26
- Amends [0044](0044-drain-probe-workers-and-name-the-commit.md) and [0098](0098-time-out-and-cap-connections-when-serving.md)

## Context

[ADR 0098](0098-time-out-and-cap-connections-when-serving.md) closes a connection that sends no complete request in time, and lets 1,024 of them be served at once. Nothing bounded the other direction. hyper writes an answer as fast as its client takes it, and has no time limit on that: a client that asks for more than the kernel buffers, and reads none of it, kept its connection for as long as it liked. `APP_REQUEST_TIMEOUT_SECS` ends as the answer begins, and the header-read timeout runs only while a request is awaited.

It took no token. On 2026-12-26, a release build of `a119139` ran with `APP_MAX_CONNECTIONS=5`, a header-read timeout of 2 seconds and a request timeout of 3. Five connections each sent 71,500 requests for `GET /api/v1/users/me`, about 3.8 MB, and read nothing. After 15 seconds the server still held all five, and another caller's `GET /health/live` had got no answer (KI-59). Fifty connections that each asked for a file of 10 MiB, and read nothing, kept all fifty files in memory too.

A connection that closes in the usual way leaves the last of its answer with the kernel, which goes on offering it, beside the connections that count: on the same day, Linux 6.18 kept 140 KiB for a client that read nothing, for 338 seconds.

A stop waited for such a client too. `bento serve` finishes the requests in flight before it ends ([ADR 0044](0044-drain-probe-workers-and-name-the-commit.md)), and had no limit on that, though the guides gave it `APP_REQUEST_TIMEOUT_SECS`. So one client could hold an instance until it was killed, without the last of its telemetry.

The kernel makes it harder to tell a client that takes nothing from a slow one. Linux takes up to 4 MiB of an answer ahead of its client, and says that there is room again once a third of that has gone. A client that read 20 KB in each second, without a pause, looked for 50 seconds as if it took nothing, which is when the measurement ended. Cloudflare's customers [lost downloads](https://blog.cloudflare.com/the-curious-case-of-slow-downloads/) to nginx's own limit that way.

Alternatives:

- **A limit on the time for the whole answer**, as Go's `WriteTimeout` is. It would cut off a large download over a slow line, however steadily it is read.
- **The least rate at which an answer must be taken**, as Kestrel has it. It ends a client that takes a few bytes now and then, which this does not. It also needs a rate that is right for each network, and a count of what each connection has taken.
- **`TCP_USER_TIMEOUT` alone, which has the kernel do it.** It exists on Linux alone, no test can drive its clock, and that clock does not start again each time a client takes a little: with a limit of 15 seconds, it ended a client that read 11 KB in each second, without a pause, after 28. It is the only limit on what a closed connection leaves with the kernel, so it is used for that.
- **A crate for the timed stream**, `tokio-io-timeout`. What is needed of it is 40 lines.
- **Leave it to the proxy in front.** nginx closes such a connection after 60 seconds (`send_timeout`). ADR 0098 decided that the server should not depend on a proxy for a defence that it can hold itself.
- **Refuse a request that comes once a stop has begun**, with a 503 that says that it was not started. Such a request is rare, as the decision says, and to refuse it well takes more than to serve it: the headers that let a web app on another origin read the answer, and the whole body of an upload, whose client gets a reset otherwise.

## Decision

- **A write that has waited for `APP_WRITE_TIMEOUT_SECS` without its client taking anything closes the connection**: 60 seconds by default, as nginx's `send_timeout`, and `0` turns it off. `TimedWrites`, in [timed_writes.rs](../../framework/src/timed_writes.rs), wraps each connection's stream. It counts only while a write waits, so a server that takes its time over an answer is not the client's fault, and starts again each time the client takes something. So a slow download is served to its end, if its client takes about 200 KB in each such time, or about 2 MiB once it has read fast (see the consequences).
- **Once the server has closed a connection, the kernel gives up on what is left after as long** (`TCP_USER_TIMEOUT`, set as the connection ends), on Linux. With a limit of 60 seconds, it let go of the last 114 KiB of an answer after 60.3, and after 50 of the 128 KiB that were left when that limit had closed the connection.
- **The kernel takes about 128 KiB of an answer at most ahead of what it sends** (`TCP_NOTSENT_LOWAT`), on Linux, and has room for more once half of that has gone. The client that reads 20 KB in each second then took something every 6.5 seconds or less. The kernel also holds 0.2 MiB for a client that does not read, in place of 4, which a container's memory limit counts.
- **A stop gives clients `APP_REQUEST_TIMEOUT_SECS`, and 10 seconds more, to take their answers.** A request may still come in the first 5 seconds, if its headers had begun to arrive, on a new connection: hyper closes the others that wait for one as the stop begins, and the server closes that one if its headers take longer. So each request on one of Bento's own routes has its answer 5 seconds before the end, or the 503 that ends it, and the client of the last one has those 5 to take it. What clients have not taken by then is lost as the process ends.
- **It waits for each request that runs, however long that takes.** A route of the project's own, from `Bento::router`, has no limit on its time, and to end the process under it would leave what it does half done. Its client has 5 seconds from its end.
- The connections of `bento work`'s health probes get all of this too, but the stop: the process waits for none of them, since nobody needs a probe's answer once the workers have ended.
- `socket2` becomes a direct dependency of `framework`, for the kernel's two options. It was in the tree already, under tokio.

## Consequences

- With a limit of 4 seconds, the server had closed the same five connections 5 seconds after they stopped sending, and answered another caller in 1 ms. With one of 5 seconds, a client that read 40 KB in each second got a file of 1.5 MiB whole, in 38 seconds.
- Downloads are no slower: ten of 100 MiB at once, on loopback, took 0.34 to 0.42 seconds over six runs, and 0.46 to 0.54 before.
- A client that pauses a download for more than a minute loses it, and starts again, since the server answers no range of a file.
- **A client that takes less than about 200 KB within the limit may be cut off**, however steadily it reads: with the default, that is 3.4 KB in each second, the speed of a poor 2G line. The kernel takes up to 64 KiB in one write beside its 128, and has room again once 64 are left, so 128 may have to go before the server sees the client take anything, and all 192 once it has closed the connection. A smaller number would not help much, since the 64 of one write stay. With a limit of 15 seconds, ten clients read a file of 600 KB, half of them with segments of 1,448 bytes. Those that read 13.6, 16 and 20 KB in each second, 204 KB and more within the limit, got it whole, and those that read 9 and 11 did not.
- **A client that reads fast first, and then slows to a crawl, may be cut off too**, as it would be behind nginx. The server sees what the client's kernel takes, not what the client reads. That kernel makes more room for a client that reads fast, and once that is full, Linux [says](https://github.com/torvalds/linux/blob/v6.18/net/ipv4/tcp_output.c#L3297) that there is room again when a sixteenth of it is free. The most room that Linux 6.18 makes by default is 32 MiB, so such a client has to read 2 MiB in each 60 seconds, 35 KB in each second. A deaf one looks the same until then, so only a longer limit helps it.
- Measured on loopback, for 130 seconds, with the default limit: clients that read 5, 10 and 20 KB in each second from the start kept their connections, and so did one that had read 40 MiB fast first and went on at 40 KB, with room for 32 MiB. With that room, or the 23 to 32 MiB that Linux had made by itself for others, those that went on at 5, 10 and 20 KB lost theirs after 60 seconds. With room for 6 to 14 MiB, those that went on at 10 and 20 KB kept theirs.
- A client that takes some 200 KB in each minute keeps its connection, as one that sends a request every 29 seconds does. `APP_MAX_CONNECTIONS` is one count for everyone, so one address can still hold every place that way. The server sees one address for everyone behind a proxy, so the limit for each address is the proxy's to set, and the guide says so.
- With a request timeout of 3 seconds, and one client that read nothing of a file of 10 MiB, `bento serve` stopped in 13 seconds, having sent its telemetry. Before, it was still there after 15, and had to be killed.
- A large download over a slow line, or an answer that never ends, such as a stream of events, is cut off when an instance has waited that long to stop. Before, it had until the instance was killed.
- **The grace period that the guide gives grows**, from 55 seconds to 70 for the image with `APP_RUN_WORKERS=false`, and from 80 to 85 with the workers. It covers those 10 seconds, and up to 6 in which the queue takes the last jobs, which the guide had left out. A project's own route that runs for longer than `APP_REQUEST_TIMEOUT_SECS` needs more.
- What a closed connection leaves with the kernel, up to 192 KiB, still counts towards no cap of the server's, for `APP_WRITE_TIMEOUT_SECS` at most. A container's memory limit counts it, and Linux limits how many such sockets there are (`net.ipv4.tcp_max_orphans`).
- **For a project:** `framework::ConnectionLimits` has two more fields, `write_timeout` and `stop_timeout`, which a project that calls `framework::serve` itself sets.
