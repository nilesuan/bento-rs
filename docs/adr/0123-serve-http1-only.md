# 0123. Serve HTTP/1 only

- Status: accepted
- Date: 2026-12-23
- Amends: [0098](0098-time-out-and-cap-connections-when-serving.md)

## Context

[ADR 0098](0098-time-out-and-cap-connections-when-serving.md) gave `bento serve` a header-read timeout, an accept-to-first-request deadline and a connection cap, to close a slow-headers denial of service ([GHSA-xqv5-5mvh-x7qw]). Its consequences said the denial of service was "closed at the server for every protocol". That does not hold for HTTP/2.

The accept-to-first-request deadline (the `tokio::select!` in `serve_connection`) bounds only the time from a connection opening to its *first* request: a signal fires on the first request and disarms the deadline, so that a long-lived request is not cut off. After the first request a connection is served to its end with no further deadline from `serve`. On HTTP/1 that is safe, because hyper's own header-read timeout re-arms while a kept-alive connection waits for the next request's head, so an idle HTTP/1 connection is still closed. HTTP/2 has no such bound: the `auto::Builder`'s HTTP/2 side takes no idle timeout, and an HTTP/2 keep-alive PING only detects a peer that has gone away, not one that answers while holding its streams idle. So a client can open `APP_MAX_CONNECTIONS` HTTP/2 connections, send one request on each, then hold them idle for ever, keeping every connection-cap slot — the exhaustion [ADR 0098] set out to prevent.

A per-connection idle timeout for HTTP/2 would have to re-arm on each request and tell an idle connection from one busy with a long response or a slow upload; getting that wrong cuts legitimate traffic, which is why hyper offers no such knob and why HTTP/1's head-only timeout is the shape that works. The threat model already assumes a TLS-terminating reverse proxy in front of every instance (TB-01), and such a proxy terminates the client's HTTP/2 and speaks HTTP/1 to the backend. The server serves REST and GraphQL as request/response JSON, has no subscriptions (`AppSchema` uses `EmptySubscription`) and no other WebSocket or upgrade route, so it gains nothing from HTTP/2 to the backend.

## Decision

- `serve` serves **HTTP/1 only**. The `hyper_util` `auto::Builder` is restricted with `http1_only()`, and each connection is served with `serve_connection` rather than `serve_connection_with_upgrades`: `http1_only()` has no effect on the upgrades path, and the server has no connection upgrades to keep. With the version fixed to HTTP/1 the builder skips its untimed protocol-detection read and hands the connection straight to hyper's HTTP/1 server, where the header-read timeout is armed from the first byte.
- The accept-to-first-request deadline, the connection cap, the graceful drain and the per-connection error handling from [ADR 0098] are unchanged. The deadline now backs up hyper's header-read timeout for the phase before the first request; hyper's header-read timeout bounds every idle period after that.
- The `bento work` health-probe server (`APP_HEALTH_PORT`) is served through the same `serve` function, so it too has a timer, a header-read timeout and a connection cap, where it was on a bare `axum::serve` before. [GHSA-xqv5-5mvh-x7qw]'s fix names both listeners.

## Consequences

- An idle connection is closed within the header-read timeout, and HTTP/2 is not served at all, so no connection can hold a connection-cap slot while idle. The denial of service [ADR 0098] described is closed for the protocols the server speaks.
- The server no longer answers HTTP/2. A deployment that pointed an HTTP/2 (h2c prior-knowledge) client or proxy straight at the server must let the proxy speak HTTP/1 to it, as the reference deployment already does. This is a breaking change for such a deployment; the template ships no HTTP/2-only client, and REST, GraphQL and the health probes are unaffected.
- If a project later adds a WebSocket or other HTTP Upgrade route, it serves it with hyper's own `http1::Builder` and `with_upgrades`, and wraps the connection so that `GracefulShutdown` still watches it — `hyper_util` implements `GracefulConnection` for the `auto` connection, not for `http1::UpgradeableConnection`. `serve_connection_with_upgrades` must not be used, because it turns HTTP/2 auto-detection back on.

[GHSA-xqv5-5mvh-x7qw]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xqv5-5mvh-x7qw
