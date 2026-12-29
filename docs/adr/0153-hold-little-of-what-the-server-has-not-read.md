# 0153. Hold little of what the server has not read

- Status: accepted
- Date: 2026-12-26
- Amends [0098](0098-time-out-and-cap-connections-when-serving.md), [0149](0149-hear-out-a-client-that-is-answered-early.md) and [0152](0152-count-a-connection-until-its-client-has-its-answers.md)
- Amended by [0154](0154-limit-what-large-answers-take.md): an answer of more than 64 KiB, which this left without a limit, has one
- Amended by [0163](0163-let-a-burst-of-connections-wait-to-be-accepted.md): as many connections as are served at once, 128 at least and 512 at most, wait to be accepted, where 128 did, so they hold 128 MiB at most, not 32

## Context

[ADR 0152](0152-count-a-connection-until-its-client-has-its-answers.md) limits what the kernel holds of a connection's answers. Nothing limited what is held of its requests, before the server has read them.

- **The kernel** gives a connection more room for what comes, the more the server reads: up to 6 MiB on Linux, and up to 32 since its version 6.16 (the third number of [`net.ipv4.tcp_rmem`](https://docs.kernel.org/networking/ip-sysctl.html)). The server reads no request while the answer to the one before waits for the client. So a client that sends a lot, takes the answers, and then takes none has the server stop reading, and fills that room. It stays full for `APP_WRITE_TIMEOUT_SECS`.
- **hyper** reads into a buffer that grows to 408 KiB for a client that sends fast, and keeps that until the connection ends.

It took no token (#481, KI-61). On 2026-12-26, a release build that serves as `810bdc9` does ran with the default limits. A client opened one connection after another, eight at a time. On each, it sent requests with 12 KiB of headers and took their answers for a hundredth of a second, and then took no more. After 2.4 seconds, 142 connections had left 305 MiB with the kernel, up to 10.8 MiB each, and the server itself had gone from 34 to 106 MiB. The server serves up to 1,024 at once. A container's memory limit counts what the kernel holds for it where it goes by cgroup v2, as in ADR 0152.

Alternatives:

- **Leave it to the proxy in front.** One that takes each request whole before it passes it on, as nginx does by default, lets none of this through. As in ADR 0152, the server should not depend on one for a defence that it can hold itself.
- **Have each project lower Linux's own limit** (`net.ipv4.tcp_rmem`). It is the machine's setting, or the pod's, for every program there, and most projects would not know that they need it.
- **Set the size on each connection as it is accepted, and nowhere else.** Linux has told the client by then how much it may send, and may not tell it more: over the line below, as little as 80 KiB in a round trip, half of what it is now.
- **Give uploads more.** What a connection is for shows only once its request has been read. A buffer with a set size no longer grows by itself, and the server may set no more than twice `net.core.rmem_max`, 416 KiB on many systems.
- **Hold more than 256 KiB**, for the speed of an upload over a long way, as in the consequences. Each MiB more for one connection is a GiB more for 1,024. A proxy beside the server makes up for the speed, and nothing for the memory.

## Decision

- **The kernel holds 256 KiB at most of what a connection has sent and the server has not read**, with what it keeps beside the bytes themselves. In [serve.rs](../../framework/src/serve.rs), the listener has a receive buffer of that size (`SO_RCVBUF`), which each connection takes over from it, so that Linux goes by it from the first packet on. A connection that came before the listener had it gets it as it is accepted.
- **hyper's two buffers hold some 64 KiB each** (`max_buf_size`): what it reads ahead, and what it gathers of an answer before it writes that.
- **So a request's line and headers may take 64 KiB.** One whose headers have not ended by then gets hyper's 431, as at 408 KiB before. A longer one may still pass, up to some 110 KiB, where all of it comes at once. Node takes [16 KiB](https://nodejs.org/api/http.html#httpmaxheadersize) by default.
- **A client whose request hyper refuses by itself, as that one, is heard out too**, as [ADR 0149](0149-hear-out-a-client-that-is-answered-early.md) has it for one that a handler answers early: it may still be sending, and a reset would take the answer from it.
- **A client is heard out for 10 seconds at most**, where ADR 0149 had 5. Many look for the answer only once they have sent all, and that takes longer now for one that is far away.
- There is no setting.

## Consequences

- **What a connection holds has a limit both ways**: 0.5 MiB with the kernel, and some 0.15 with the server. That is some 670 MiB for the default of 1,024, beside the files that they carry, and beside each answer of more than 64 KiB: hyper's limit counts pieces, and it keeps an answer that is one, as JSON is, until its client has taken it, however large it is. Nothing limits those yet (#484). In the trial above, 207 connections now left 24 MiB of requests with the kernel, 0.2 MiB each at most, and the server went from 37 to 60 MiB. With all 1,024 slots taken so, by clients with small buffers, the kernel held 528 MiB for both ends of the connections, and the server took 116.
- **That does not leave room for everything at once in the 768 MiB of the Kubernetes example**: the files that a server carries at once may take up to 528 of them ([ADR 0151](0151-send-downloads-as-the-store-gives-them-a-limited-number-at-once.md)). No such client gets past a proxy that takes each request whole and reads each answer as it comes. For a server without one, the [guide](../guides/run-the-image.md) says how much memory to give it, or how many connections.
- **A client far away sends a large file more slowly**, unless a proxy beside the server takes it in: some 160 to 220 KiB go in each round trip, by the size of the packets, and 128 at most before Linux 6.6. Over a simulated line of 20 ms, a file of 20 MiB went at 7.6 MB a second, and over one of 100 ms at 1.5, where it had gone at 58 and 12. ADR 0152 has the same cost for downloads. Near the server nothing changes: ten uploads of 100 MiB at once, on loopback, took 1.0 second in each of three rounds, before and after.
- **So an upload from far away may run out of its time**, `APP_REQUEST_TIMEOUT_SECS`, 30 seconds by default. From 100 ms away some 45 MB come in that time, and from 600, as by satellite, some 7, which is less than the 10 MiB that are taken by default. Without such a proxy, a project that takes larger files, or takes them from further away, needs more time for them.
- Over the line of 100 ms, a client that sent 10 MiB without a token, and looked for its 401 only then, lost it with ADR 0149's 5 seconds. With 10 it got it after 6.4 seconds, and from 150 ms away after 9.7. One that sends for longer still gets a reset.
- A project that takes large files from far away, with no such proxy, can raise `MOST_UNREAD` in `serve.rs`, and `net.core.rmem_max` with it, at that much more memory for each connection.
- Connections that wait to be accepted, once every slot is taken, hold as much, and count towards nothing. 128 of them wait at most (#480), so that is 32 MiB.
- On a system other than Linux, the receive buffer has that size too, and what the kernel holds of answers has no limit, as before.
