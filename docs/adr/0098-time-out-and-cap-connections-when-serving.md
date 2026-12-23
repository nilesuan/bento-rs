# 0098. Time out and cap connections when serving

- Status: accepted
- Date: 2026-12-23

## Context

`bento serve` served its router with `axum::serve(listener, …).with_graceful_shutdown(…)`. `axum::serve` builds hyper connections with no timer, so it sets no timeout on reading a request's headers and no cap on how many connections it serves at once.

The router has a per-request timeout (`APP_REQUEST_TIMEOUT_SECS`, a `tower_http` layer) and a request body limit (`FILES_MAX_BYTES` and the 64 KiB default elsewhere). Neither covers a connection that has not yet sent a full request: the per-request timeout starts only once the request's head has been read and the handler is running, and a body limit applies only to a body. A connection that opens and then sends its request headers one byte at a time, or stops after the first byte, is therefore held open for as long as the client keeps it, reading nothing the server can act on. Enough such connections tie up the process's tasks, file descriptors and memory — a slow-headers denial of service ([GHSA-xqv5-5mvh-x7qw]).

This cannot be fixed with a `tower` layer in the router. A `tower` layer runs per request, after hyper has parsed the request's head; while the head is still being read there is no request for a layer to act on. The timeout has to sit at the connection layer, where the bytes are read — which is hyper's, not axum's router's.

The threat model assumes a TLS-terminating reverse proxy in front of the server (TB-01), and such a proxy usually caps slow and idle connections, which is why this was rated medium. But the server should not depend on a proxy for a defense it can hold itself, and a deployment may expose it directly.

hyper's higher-level builder, `hyper_util::server::conn::auto::Builder`, serves a connection and, given a timer, enforces a header-read timeout (and an idle timeout between kept-alive requests). It is what `axum::serve` wraps; using it directly is the supported way to set these. A count of connections in flight bounds how many are served at once.

## Decision

- The connection-accept loop moves out of `serve` in `server/src/main.rs` into a `serve` function in `server/src/serve.rs`, taking the listener, the router, a `ConnectionLimits`, and the shutdown future. Extracting it lets the behaviour be tested without the full binary or any service (`server/src/serve.rs` has unit tests that open real TCP connections to an ephemeral port).
- Each connection is served through one `hyper_util::server::conn::auto::Builder` with a `TokioTimer` set on HTTP/1 and HTTP/2, and, for HTTP/1, a header-read timeout of `limits.header_read_timeout`. A connection that does not send its request headers within that time is closed; the timeout also bounds how long a kept-alive connection may sit idle between requests. The timer is set whether or not the timeout is on, because the header-read timeout needs one.
- A `tokio::sync::Semaphore` of `limits.max_connections` permits caps how many connections are served at once: the loop takes a permit before it serves an accepted connection, and the permit is released when the connection ends, so once the cap is reached no more are served until one finishes. Accepting and acquiring both race the shutdown future, so a stop is prompt even at the cap.
- The graceful drain is kept: `serve` watches each connection with a `hyper_util` `GracefulShutdown`, and once the shutdown future resolves it stops accepting and waits for the connections in flight to finish, as `with_graceful_shutdown` did. The shutdown future `main.rs` passes is the same one as before (signal, then stop the workers' intake, then `health.drain`), so the readiness-drain that the probes rely on ([ADR 0044](0044-drain-probe-workers-and-name-the-commit.md)) is unchanged.
- The caller's address is still resolved into `ConnectInfo<SocketAddr>` (through `into_make_service_with_connect_info`), so `ClientIp::Peer` and policies that test the caller's address still work.
- `HttpConfig` gains `header_read_timeout: Option<Duration>` (`APP_HEADER_READ_TIMEOUT_SECS`, 30 seconds by default; `0` turns it off) and `max_connections: NonZeroUsize` (`APP_MAX_CONNECTIONS`, 1024 by default). `hyper-util` is added to the workspace as a direct dependency of `server` only.

## Consequences

- A connection that does not send its request headers in time, or that sits idle while kept alive, is closed rather than held, and no more than `max_connections` are served at once, so the slow-headers denial of service is bounded at the server, with or without a proxy in front.
- `server` depends on `hyper_util` directly (it was already in the tree, transitively through axum). The accept loop is now the template's code rather than `axum::serve`'s; a project that changes how connections are served edits `server/src/serve.rs`.
- A header-read timeout that is set too low closes idle kept-alive connections that clients would have reused, and a connection cap that is set too low refuses load a deployment could serve; both are configurable, and the defaults (30 seconds, 1024) suit an instance behind a proxy. A deployment facing the internet directly may want a lower timeout and a cap sized to its resources.
- The per-request timeout, the body limit, and where a policy that refuses a request is checked are all unchanged; this adds a connection-layer bound, it does not move any existing one.

[GHSA-xqv5-5mvh-x7qw]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xqv5-5mvh-x7qw
