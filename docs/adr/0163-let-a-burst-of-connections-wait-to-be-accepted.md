# 0163. Let a burst of connections wait to be accepted

- Status: accepted
- Date: 2026-12-29
- Amends [0153](0153-hold-little-of-what-the-server-has-not-read.md): as many connections as are served at once, 128 at least and 512 at most, may wait to be accepted, where 128 did, so those that wait hold 128 MiB at most, not 32

## Context

`bento serve` listened through tokio's `TcpListener::bind`, which has the kernel keep 128 connections that the server has not accepted yet, whatever the system allows: mio, beneath it, asks for 128, as Rust's standard library does. Linux takes the lower of that and `net.core.somaxconn`, 4,096 by default since Linux 5.4. Once that room is full, it drops each new connection without a word, and the client tries again a second later ([#480](https://github.com/nilesuan/bento-rs/issues/480)).

So a burst of connections had some of its callers wait a second for answers that take a millisecond. A proxy that opens its connections again after a restart makes such a burst, and one that gives up on a connection within a second shows it to its callers as an error. On 2026-12-26, a release build of `45111d4` on 4 cores took 1,000 connections made at the same moment: 379, 26 and 293 of them waited a second, in three rounds.

More room lets in no flood that the cap stops: whoever can fill 128 places can fill 512. But a connection that waits may have sent already. The kernel holds that, up to the connection's receive buffer, 256 KiB since [ADR 0153](0153-hold-little-of-what-the-server-has-not-read.md), and nothing counts it. So each place is 0.25 MiB that anyone can take: 32 MiB for 128, 128 for 512 and 1 GiB for 4,096. The [guide](../guides/run-the-image.md) counts on 32 for a server that serves 64 connections at once, to fit it into 768 MiB.

## Decision

- **`framework::listen` makes the listener of `serve`** as `TcpListener::bind` did, `SO_REUSEADDR` on Unix included, so that a server starts again at once on the port that it has just left. Only the room differs, and that it gives the listener [ADR 0153](0153-hold-little-of-what-the-server-has-not-read.md)'s limit before any connection comes, where `serve` gave it as it started. One that came between held the system's default: 128 KiB with Linux's own, but more where `net.ipv4.tcp_rmem` is raised.
- **As many connections may wait to be accepted as are served at once, `APP_MAX_CONNECTIONS`, 128 at least and 512 at most.** So a server that serves 1,024 at once, the default, has 512 wait, and one that serves 64 has 128, as before. #480 proposed 512 for every server: that is 96 MiB more than the guide counts on for one that serves 64.
- **No setting of its own.** The cap says how large a server is, and Linux keeps fewer where `net.core.somaxconn` is lower.
- **The workers' probes keep tokio's listener** (`APP_HEALTH_PORT`): only the platform connects there.

## Consequences

- With the default cap, a burst waits for the server. On 2026-12-29, two debug builds of this change on 4 cores, one with room for 128 and one with 512, took bursts of connections made at once, each asking for `GET /health/live`, three rounds of each size. With 128, 35 of 400 waited a second in the first round, and 379 and 192 of 1,000 in the first two, while Linux dropped a connection 1,079 times. With 512, none waited, and none was dropped. The slowest answer took 0.10 s.
- Those that wait hold up to 128 MiB of what their clients sent with the default cap, and 32 MiB with a cap of 128 or less, as before. The guide counts it in: a replica with no proxy in front that takes requests whole is to have 1.75 GiB, where it was 1.5, since all that the guide counts comes to 1,466 MiB, and the server itself takes some too. One with a cap of 64 has 128 wait, as before, so its advice stays.
- Where every slot is taken, up to 512 wait in turn for one, where their clients would have tried again after 1, 3 and 7 seconds.
- A server that stops while every slot is taken resets those that wait, as Linux does when a listener closes, with any request that they have sent: up to 512 with the default cap, where it was 128. A proxy should not send a request that may have changed data to another server once it has sent it, so it answers those with an error. Before, those past the 128 were refused as the server stopped, which a proxy tries on another server. The shutdown delay keeps this from an ordinary stop: the server still accepts while it runs, and the proxy stops sending it connections before it ends.
- macOS keeps 128 at most by default (`kern.ipc.somaxconn`), so nothing changes there.
- A project that calls `framework::serve` with a listener of its own keeps 128, unless it makes the listener with `framework::listen`.
