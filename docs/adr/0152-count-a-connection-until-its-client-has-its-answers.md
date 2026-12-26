# 0152. Count a connection until its client has its answers

- Status: accepted
- Date: 2026-12-26
- Amends [0098](0098-time-out-and-cap-connections-when-serving.md), [0147](0147-close-a-connection-whose-client-takes-nothing.md) and [0149](0149-hear-out-a-client-that-is-answered-early.md)

## Context

`APP_MAX_CONNECTIONS` limits how many connections the server serves at once ([ADR 0098](0098-time-out-and-cap-connections-when-serving.md)), and so what all of them may hold. A connection counted until hyper was done with it, which is when the kernel has the last of its answers. The kernel may hold up to 192 KiB of them then, for a client that reads nothing. [ADR 0147](0147-close-a-connection-whose-client-takes-nothing.md) had the kernel give up on that after `APP_WRITE_TIMEOUT_SECS`, which bounds how long a closed connection leaves something behind. Nothing bounded how many did.

It took no token, and little traffic (#474, KI-60). On 2026-12-26, a release build of `45111d4` ran with the default limits. A client opened 2,000 connections, sent 714 requests for `GET /health/live` on each, the last with `Connection: close`, and read nothing: 50 MiB, in 5.2 seconds. The server had closed all 2,000 by then, and the kernel held 413 MiB of answers for them, five times what the server itself held. One caller with a token, who asked 2,000 times for a file of 120 KiB, left 403 MiB in 0.7 seconds. A container's memory limit counts this where it goes by cgroup v2, as Kubernetes does today, and the kernel ends the server once it is over.

Alternatives:

- **Leave it to Linux, or to the proxy in front.** Linux limits how many closed connections may hold something (`net.ipv4.tcp_max_orphans`), by the memory of the machine and not of the container: 65,536 with 16 GB. A proxy that reads each answer as it comes, as nginx does by default, leaves nothing. ADR 0098 decided that the server should not depend on one for a defence that it can hold itself.
- **Wait until the client closes its side.** It is easy to see. But a client that keeps its connections for the next request may not look at one again until it has that request, and would keep the slot until the limit is up, though it had its answer long ago.
- **Ask the kernel how much is left** (`SIOCOUTQ`, `TCP_INFO`). It takes `unsafe`, which the workspace forbids, or a crate that wraps it, which neither `socket2` 0.6.5 nor `rustix` 1.1.7 does. And it does not say when that changes, so the server would have to ask again and again.
- **Have the kernel say once it has sent everything** (`TCP_NOTSENT_LOWAT`). It keeps what it has sent until the client acknowledges that, so a client that stops doing so could leave as much.
- **Drop what is left at once.** Clients on a slow line would lose the end of their last answer.
- **Have the kernel give up sooner.** It would shorten what each connection leaves, and still not say how many do.

## Decision

- **A connection counts among `APP_MAX_CONNECTIONS` until its client has acknowledged all of its answers**, but for the last 3 KB or so, on Linux. That is so however the connection ends. hyper leaves the stream to [closing.rs](../../framework/src/closing.rs), and [serve.rs](../../framework/src/serve.rs) frees the slot after that.
- **The client has `APP_WRITE_TIMEOUT_SECS` for it, once.** What it has not taken by then is dropped, with a reset, so that it does not take what it has for all of the answer. A client that took nothing for that long while hyper still wrote gets no more time.
- **The kernel says when it is so.** Linux calls a socket writable while a third of its send buffer is free, and counts there what is not sent and what is not acknowledged. So the server makes the buffer as small as Linux lets it, 4,608 bytes, and waits until it can write again. What the buffer holds already stays. A connection on which the server wrote no more than 3 KB in all cannot leave more, so it closes at once.
- **Only then does the server say that nothing more comes**, since Linux calls a socket writable from there on, whatever it holds. For a client that is still sending ([ADR 0149](0149-hear-out-a-client-that-is-answered-early.md)), the server reads that at the same time, for 5 seconds at most, as before.
- **A stop waits for these connections too**, within the time that ADR 0147 gives clients.
- `TCP_USER_TIMEOUT` stays, for those 3 KB, and for what the process leaves with the kernel as it ends.
- There is no setting.

## Consequences

- What the kernel holds for clients that read nothing has a limit: about 0.2 MiB for each of `APP_MAX_CONNECTIONS`, 210 MiB with the default. A project that gives its container less memory than that lowers the cap.
- **A connection may count for longer than before**: for up to 60 seconds after its last answer, with the default, if its client has not taken all of it. A client that has vanished looks the same. One that sends `Connection: close`, or that the server closes after 30 idle seconds, keeps its slot until then.
- So whoever holds every slot shuts the others out, as before (ADR 0147): a limit for each address is still the proxy's to set.
- A client that goes by the close to know where an answer ends, as HTTP/1.0 has it for one without a length, learns of it about a round trip later, if that answer is larger than 3 KB. No other client has to wait for the close.
- To close a connection takes about 3 microseconds of processor time more, and about 15 more where the server wrote over 3 KB on it. On 4 cores, which the client shared, the server took 34,500 connections a second for one `GET /health/live` each, and 36,400 before.
- With `APP_WRITE_TIMEOUT_SECS=0`, a client that takes nothing of its last answer keeps its slot for as long as it likes, as one does that takes nothing of any other.
- **A closed connection can still leave the last 3 KB of its answers, and the socket itself**, for `APP_WRITE_TIMEOUT_SECS` at most, and this counts towards nothing. A client's system acknowledges what arrives by itself, read or not, so it takes a client that is made not to, or whose network has gone. 4,000 connections that acknowledged nothing left 32 MiB, some 8 KiB each, so it takes 26 times as many as before to leave as much. Linux keeps 65,536 of them at most with 16 GB. To count these too, the server would have to wait until the client closes its side, or to ask the kernel.
- On a system other than Linux, a connection counts until hyper is done with it, as before.
