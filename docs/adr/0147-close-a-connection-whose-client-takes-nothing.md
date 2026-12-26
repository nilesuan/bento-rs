# 0147. Close a connection whose client takes nothing of its answer

- Status: accepted
- Date: 2026-12-26
- Amends [0044](0044-drain-probe-workers-and-name-the-commit.md) and [0098](0098-time-out-and-cap-connections-when-serving.md)

## Context

[ADR 0098](0098-time-out-and-cap-connections-when-serving.md) closes a connection that sends no complete request in time, and lets 1,024 of them be served at once. Nothing bounded the other direction. hyper writes an answer as fast as its client takes it, and has no time limit on that: a client that asks for more than the kernel buffers, and reads none of it, kept its connection for as long as it liked. `APP_REQUEST_TIMEOUT_SECS` ends as the answer begins, and the header-read timeout runs only while a request is awaited.

It took no token. On 2026-12-26, a release build of `a119139` ran with `APP_MAX_CONNECTIONS=5`, a header-read timeout of 2 seconds and a request timeout of 3. Five connections each sent 71,500 requests for `GET /api/v1/users/me`, about 3.8 MB, and read nothing. After 15 seconds the server still held all five, and another caller's `GET /health/live` had got no answer (KI-59). Fifty connections that each asked for a file of 10 MiB, and read nothing, kept all fifty files in memory too.

A stop waited for such a client too. `bento serve` finishes the requests in flight before it ends ([ADR 0044](0044-drain-probe-workers-and-name-the-commit.md)), and had no limit on that, though the guides gave it `APP_REQUEST_TIMEOUT_SECS`. So one client could hold an instance until it was killed, without the last of its telemetry.

The kernel makes it harder to tell a client that takes nothing from a slow one. Linux takes up to 4 MiB of an answer ahead of its client, and says that there is room again once a third of that has gone. A client that read 20 KB in each second, without a pause, looked for 50 seconds as if it took nothing, which is when the measurement ended. Cloudflare's customers [lost downloads](https://blog.cloudflare.com/the-curious-case-of-slow-downloads/) to nginx's own limit that way.

Alternatives:

- **A limit on the time for the whole answer**, as Go's `WriteTimeout` is. It would cut off a large download over a slow line, however steadily it is read.
- **The least rate at which an answer must be taken**, as Kestrel has it. It ends a client that takes a few bytes now and then, which this does not. It also needs a rate that is right for each network, and a count of what each connection has taken.
- **`TCP_USER_TIMEOUT`, which has the kernel do it.** It exists on Linux alone, no test can drive its clock, and a client that takes a byte each minute passes.
- **A crate for the timed stream**, `tokio-io-timeout`. What is needed of it is 40 lines.
- **Leave it to the proxy in front.** nginx closes such a connection after 60 seconds (`send_timeout`). ADR 0098 decided that the server should not depend on a proxy for a defence that it can hold itself.

## Decision

- **A write that has waited for `APP_WRITE_TIMEOUT_SECS` without its client taking anything closes the connection**: 60 seconds by default, as nginx's `send_timeout`, and `0` turns it off. `TimedWrites`, in [timed_writes.rs](../../framework/src/timed_writes.rs), wraps each connection's stream. It counts only while a write waits, so a server that takes its time over an answer is not the client's fault, and starts again each time the client takes something. So a slow download is served to its end.
- **The kernel takes at most 128 KiB of an answer ahead of what it sends** (`TCP_NOTSENT_LOWAT`), on Linux. It then says that there is room each time 64 KiB have gone: the client that reads 20 KB in each second was seen to take something every 6.5 seconds. It also holds 0.2 MiB for a client that does not read, in place of 4, which a container's memory limit counts.
- **A stop waits for the requests in flight for `APP_REQUEST_TIMEOUT_SECS` at most**, as long as a request may take, and then goes on. An answer that its client still takes goes on too, until the process ends.
- The connections of `bento work`'s health probes get all of this too.
- `socket2` becomes a direct dependency of `framework`, for that option. It was in the tree already, under tokio.

## Consequences

- With a limit of 4 seconds, the server had closed the same five connections 5 seconds after they stopped sending, and answered another caller in 1 ms. With one of 5 seconds, a client that read 40 KB in each second got a file of 1.5 MiB whole, in 38 seconds.
- Downloads are no slower: ten of 100 MiB at once, on loopback, took 0.34 to 0.44 seconds over six runs, and 0.44 to 0.59 before.
- A client that pauses a download for more than a minute loses it, and starts again, since the server answers no range of a file.
- A client that takes 64 KiB in each minute keeps its connection, as one that sends a request every 29 seconds does. The cap on connections, a proxy in front, and the limits on what a caller may do bound what that costs.
- A client whose own buffer is large, and which read fast before it slowed down, may go for more than a minute without its kernel asking for more. It loses its connection, as it would behind nginx.
- With a request timeout of 3 seconds, and one client that read nothing of a file of 10 MiB, `bento serve` stopped in 3.1 seconds, having sent its telemetry. Before, it was still there after 15, and had to be killed.
- A large download over a slow line may be cut off as an instance stops. Before, it had until the instance was killed.
- **For a project:** `framework::ConnectionLimits` has two more fields, `write_timeout` and `stop_timeout`, which a project that calls `framework::serve` itself sets.
