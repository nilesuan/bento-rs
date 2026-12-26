# 0152. Count a connection until its client has its answers

- Status: accepted
- Date: 2026-12-26
- Amends [0098](0098-time-out-and-cap-connections-when-serving.md), [0147](0147-close-a-connection-whose-client-takes-nothing.md) and [0149](0149-hear-out-a-client-that-is-answered-early.md)
- Amended by [0153](0153-hold-little-of-what-the-server-has-not-read.md): what the kernel holds of a connection's requests has a limit too, so that one takes some 0.65 MiB in all, where this counted 0.25 for its answers

## Context

`APP_MAX_CONNECTIONS` limits how many connections the server serves at once ([ADR 0098](0098-time-out-and-cap-connections-when-serving.md)), and so what all of them may hold. Two things escaped it, both of them answers that the kernel holds for a client that does not take them.

**A connection that had closed.** One counted until hyper was done with it, which is when the kernel has the last of its answers. The kernel may hold up to 192 KiB of them then, for a client that reads nothing. [ADR 0147](0147-close-a-connection-whose-client-takes-nothing.md) had the kernel give up on that after `APP_WRITE_TIMEOUT_SECS`, which bounds how long a closed connection leaves something behind. Nothing bounded how many did.

It took no token, and little traffic (#474, KI-60). On 2026-12-26, a release build of `45111d4` ran with the default limits. A client opened 2,000 connections, sent 714 requests for `GET /health/live` on each, the last with `Connection: close`, and read nothing: 50 MiB, in 5.2 seconds. The server had closed all 2,000 by then, and the kernel held 413 MiB of answers for them, five times what the server itself held. One caller with a token, who asked 2,000 times for a file of 120 KiB, left 403 MiB in 0.7 seconds. A container's memory limit counts this where it goes by cgroup v2, as Kubernetes does today, and the kernel ends the server once it is over.

**A client that takes a lot, and then stops.** ADR 0147 has the kernel take about 128 KiB ahead of what it sends. What it has sent does not count there, and the kernel keeps it until the client acknowledges it. The more a client takes, the more Linux has on its way to it, up to 4 MiB. Clients at the end of a line of 100 ms, simulated, took 6 MiB of a file and acknowledged nothing more: they left 2.3 MiB each. One at 200 ms left 4, after 12 MiB. So 1,024 of them could have the kernel hold 4 GiB.

Alternatives:

- **Leave it to Linux, or to the proxy in front.** Linux limits how many closed connections may hold something (`net.ipv4.tcp_max_orphans`), by the memory of the machine and not of the container: 65,536 with 16 GB. A proxy that reads each answer as it comes, as nginx does by default, leaves nothing. ADR 0098 decided that the server should not depend on one for a defence that it can hold itself.
- **Wait until the client closes its side.** It is easy to see. But a client that keeps its connections for the next request may not look at one again until it has that request, and would keep the slot until the limit is up, though it had its answer long ago.
- **Ask the kernel how much is left** (`SIOCOUTQ`, `TCP_INFO`). It takes `unsafe`, which the workspace forbids, or a crate that wraps it, which neither `socket2` 0.6.5 nor `rustix` 1.1.7 does. And it does not say when that changes, so the server would have to ask again and again.
- **Have the kernel say once it has sent everything** (`TCP_NOTSENT_LOWAT`). It keeps what it has sent until the client acknowledges that, so a client that stops doing so could leave as much.
- **Drop what is left at once.** Clients on a slow line would lose the end of their last answer.
- **Have the kernel give up sooner.** It would shorten what each connection leaves, and still not say how many do.
- **Give the kernel's buffer a size, and leave it at that** (`SO_SNDBUF`). Linux does not hold to it: it tops up the last packet that waits, once it has sent a part of that, however much it holds. With a buffer of 256 KiB, this server still held up to 1.7 MiB for one of 32 clients, and a server of a few lines up to 3.1.
- **Leave the buffer to Linux, and have a project count 4 MiB for each connection.** The default of 1,024 would take 4 GiB.
- **Let the kernel hold more than 256 KiB**, for the speed of a download over a long way, as in the consequences. Each MiB more for one is a GiB more for 1,024. A proxy beside the server makes up for the speed, and nothing for the memory.

## Decision

- **A connection counts among `APP_MAX_CONNECTIONS` until its client has acknowledged all of its answers**, but for the last 3 KB or so, on Linux. That is so however the connection ends, by a handler that panics too. hyper leaves the stream to [closing.rs](../../framework/src/closing.rs), and [serve.rs](../../framework/src/serve.rs) frees the slot after that.
- **Until then, the kernel holds 256 KiB of them at most**, on Linux. In [timed_writes.rs](../../framework/src/timed_writes.rs), each connection gets a send buffer of 192 KiB, which grows no more, and each write is 128 KiB at most. Before each, the server asks the kernel whether it has room (`poll`), which Linux says while a third of the buffer is free, counting there what is not sent and what is not acknowledged.
- **The client has `APP_WRITE_TIMEOUT_SECS` for the end of its answers, once**, which are those 256 KiB at most. What it has not taken by then is dropped, with a reset, so that it does not take what it has for all of the answer. A client that took nothing for that long while hyper still wrote gets no more time.
- **The kernel says when it has them, to the same question.** The server makes the buffer as small as Linux lets it, 4,608 bytes, and waits until there is room. What the buffer holds already stays. A connection on which the server wrote no more than 3 KB in all cannot leave more, so it closes at once.
- **Only then does the server say that nothing more comes**, since Linux says from there on that it has room, whatever it holds. For a client that is still sending ([ADR 0149](0149-hear-out-a-client-that-is-answered-early.md)), the server reads that at the same time, for 5 seconds at most, as before.
- **A stop waits for these connections too**, within the time that ADR 0147 gives clients.
- `TCP_USER_TIMEOUT` stays, for those 3 KB, and for what the process leaves with the kernel as it ends.
- `rustix` becomes a direct dependency of `framework` on Linux, for `poll`, which neither tokio nor `socket2` has. It was in the tree already, under async-graphql. `socket2` is one on every system now, not only on Linux.
- There is no setting.

## Consequences

- What the kernel holds of answers has a limit: 0.25 MiB for each of `APP_MAX_CONNECTIONS`, 256 MiB with the default, whatever clients do. For the 2,000 clients above that read nothing, it held 145 MiB at most, and nothing for a connection that had closed. Of 32 that took 6 MiB of a file, 100 ms away, and then acknowledged nothing more, 24 left 128 KiB, and none over 248. A project that gives its container less memory lowers the cap.
- **A connection carries 256 KiB at most in each round trip**, so a client far away gets a large file more slowly, unless a proxy beside the server reads each answer as it comes, as nginx does by default. Over a simulated line of 20 ms, a file of 10 MiB came at 8.3 MB a second, and over one of 100 ms at 1.8, where it had come at 67 and 14, as fast as the client there went. Near the server little changes: ten downloads of 100 MiB at once, on loopback, took 364 to 410 ms over 5 rounds, and 356 to 389 before.
- **A connection may count for longer than before**: for up to 60 seconds after its last answer, with the default, if its client has not taken all of it. A client that has vanished looks the same. One that sends `Connection: close`, or that the server closes after 30 idle seconds, keeps its slot until then.
- **A client that reads slowly has to take 256 KiB within the limit to be sure of its whole answer**, 4.4 KB in each second with the default, where ADR 0147 counted about 200 KB: that much may be left once the server has written all of it. Few leave more than 128.
- So whoever holds every slot shuts the others out, as before (ADR 0147): a limit for each address is still the proxy's to set.
- A client that goes by the close to know where an answer ends, as HTTP/1.0 has it for one without a length, learns of it about a round trip later, if that answer is larger than 3 KB. No other client has to wait for the close.
- A download whose client does not take it keeps its place ([ADR 0151](0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)) from some 110 KiB on, where it was 128: the kernel takes less of it at once. So of the 2,000 requests for a file of 120 KiB, 32 now run at once, a caller's share, and the kernel held 14 MiB.
- Each write takes one more call to the kernel, which does not show: on 16 open connections, the server gave 87,000 to 115,000 answers a second, and 90,000 to 101,000 before. A close takes some 4 microseconds of processor time more: on 4 cores, which the client shared, the server took 42,000 connections a second for one `GET /health/live` each, and 46,000 before.
- With `APP_WRITE_TIMEOUT_SECS=0`, a client that takes nothing of its last answer keeps its slot for as long as it likes, as one does that takes nothing of any other.
- **A closed connection can still leave the last 3 KB of its answers, and the socket itself**, for `APP_WRITE_TIMEOUT_SECS` at most, and this counts towards nothing. A client's system acknowledges what arrives by itself, read or not, while it has room for it. So this takes a client that gives itself next to no room and does not read, or one that is made to acknowledge nothing, or whose network has gone. 4,000 connections that acknowledged nothing left 34 MiB, some 8 KiB each, so it takes over 20 times as many as before to leave as much. Linux keeps 65,536 of them at most with 16 GB. To count these too, the server would have to wait until the client closes its side, or to ask the kernel.
- On a system other than Linux, a connection counts until hyper is done with it, as before, and the kernel holds what it makes room for.
