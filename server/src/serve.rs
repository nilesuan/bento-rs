//! Serving HTTP connections for `bento serve`.
//!
//! `axum::serve` gives hyper no timer, so it imposes no timeout on reading a
//! request's headers and no cap on how many connections it serves: a client
//! that opens a connection and sends its headers slowly, or not at all,
//! holds a connection for ever, and enough of them hold the process
//! ([GHSA-xqv5-5mvh-x7qw], [ADR 0098]). This serves each connection through
//! a `hyper_util` builder with a [`TokioTimer`] and a header-read timeout,
//! and closes any connection that has not sent a complete request within
//! that timeout — before hyper has even told HTTP/1 from HTTP/2, which it
//! does with an untimed read of its own, so a silent connection cannot sit
//! in it for ever. All of this runs behind a cap on how many connections
//! run at once, and keeps the graceful drain that
//! `axum::serve(...).with_graceful_shutdown(...)` gave.
//!
//! [GHSA-xqv5-5mvh-x7qw]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xqv5-5mvh-x7qw
//! [ADR 0098]: ../../docs/adr/0098-time-out-and-cap-connections-when-serving.md

use std::{
    net::SocketAddr,
    num::NonZeroUsize,
    pin::pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use axum::Router;
use hyper_util::{
    rt::{TokioExecutor, TokioIo, TokioTimer},
    server::{conn::auto::Builder, graceful::GracefulShutdown},
    service::TowerToHyperService,
};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, oneshot},
};
use tower::Service as _;

/// How [`serve`] bounds the connections it accepts.
#[derive(Debug, Clone, Copy)]
pub struct ConnectionLimits {
    /// The most time a connection has, from the moment it opens, to send a
    /// complete request, before it is closed; `None` turns the limit off
    /// (`APP_HEADER_READ_TIMEOUT_SECS`). This bounds a connection that sends
    /// its headers slowly or not at all, whatever protocol it speaks, and on
    /// HTTP/1 it also bounds how long a kept-alive connection may sit idle
    /// between requests.
    pub header_read_timeout: Option<Duration>,
    /// The most connections served at once (`APP_MAX_CONNECTIONS`): once this
    /// many run, no more are accepted until one ends.
    pub max_connections: NonZeroUsize,
}

/// Serves HTTP on `listener` until `shutdown` resolves, then stops accepting
/// connections and waits for the ones in flight to finish.
///
/// A connection that has not sent a complete request within
/// [`limits.header_read_timeout`](ConnectionLimits::header_read_timeout) is
/// closed, so a client that sends its headers slowly, or not at all, is
/// dropped rather than held for ever; and at most
/// [`limits.max_connections`](ConnectionLimits::max_connections) are served
/// at once, so a flood of slow connections cannot exhaust the process's
/// memory or file descriptors. `shutdown` is the caller's signal that it has
/// begun to stop — for `bento serve`, after it has drained — as the future
/// passed to `axum::serve(...).with_graceful_shutdown(...)` was.
pub async fn serve(
    listener: TcpListener,
    router: Router,
    limits: ConnectionLimits,
    shutdown: impl Future<Output = ()>,
) -> std::io::Result<()> {
    // Resolves the caller's address into `ConnectInfo<SocketAddr>`, as
    // `axum::serve` with `into_make_service_with_connect_info` did, so that
    // `ClientIp::Peer` and policies still see it.
    let mut make_service = router.into_make_service_with_connect_info::<SocketAddr>();

    let mut builder = Builder::new(TokioExecutor::new());
    // The header-read timeout needs a timer set, or it panics; set one for
    // HTTP/1 and HTTP/2 whether or not the timeout is on.
    builder.http1().timer(TokioTimer::new());
    builder.http2().timer(TokioTimer::new());
    // Pass the option as it is: `None` turns the timeout off, where skipping
    // the call would instead leave hyper's built-in 30-second default on.
    // This bounds HTTP/1 request heads; the deadline below bounds the rest.
    builder
        .http1()
        .header_read_timeout(limits.header_read_timeout);

    let graceful = GracefulShutdown::new();
    let connections = Arc::new(Semaphore::new(limits.max_connections.get()));
    let mut shutdown = pin!(shutdown);

    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, remote_addr) = match accepted {
                    Ok(pair) => pair,
                    // A per-connection accept error (a peer that closed before
                    // it was accepted) is worth retrying at once. One about the
                    // process, such as running out of file descriptors under a
                    // flood, recurs immediately, so pause first rather than spin
                    // the loop hot, as axum's `serve` does.
                    Err(error) => {
                        if is_connection_error(&error) {
                            continue;
                        }
                        tracing::warn!(%error, "accepting a connection failed; pausing briefly");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                // Wait for a slot, so that no more than `max_connections` are
                // served at once; still stop promptly if told to meanwhile.
                let permit = tokio::select! {
                    slot = Arc::clone(&connections).acquire_owned() => match slot {
                        Ok(permit) => permit,
                        // The semaphore is never closed.
                        Err(_) => continue,
                    },
                    () = &mut shutdown => break,
                };
                let tower_service = match make_service.call(remote_addr).await {
                    Ok(service) => service,
                    Err(infallible) => match infallible {},
                };
                // Fire a signal on the connection's first request, so the
                // deadline below bounds only the time until then, not the
                // requests themselves.
                let (signal, first_request) = oneshot::channel();
                let tower_service = SignalFirstRequest {
                    inner: tower_service,
                    first: Arc::new(Mutex::new(Some(signal))),
                };
                let connection = builder.serve_connection_with_upgrades(
                    TokioIo::new(stream),
                    TowerToHyperService::new(tower_service),
                );
                let watched = graceful.watch(connection.into_owned());
                let head_timeout = limits.header_read_timeout;
                tokio::spawn(async move {
                    serve_connection(watched, first_request, head_timeout).await;
                    // Freed for the next connection once this one ends.
                    drop(permit);
                });
            }
            () = &mut shutdown => break,
        }
    }

    // Stop accepting, and wait for the connections in flight to finish, as
    // the graceful shutdown of `axum::serve` did.
    drop(listener);
    graceful.shutdown().await;
    Ok(())
}

/// Drives one connection, closing it if it sends no complete request within
/// `head_timeout`. The timeout covers the whole phase before the first
/// request — including hyper's own untimed read that tells HTTP/1 from
/// HTTP/2 — so a silent or half-spoken connection is dropped rather than
/// held. Once a request arrives (signalled through `first_request`) the
/// connection is served to its end with no further deadline, so a long-lived
/// response is not cut off.
async fn serve_connection<F>(
    connection: F,
    first_request: oneshot::Receiver<()>,
    head_timeout: Option<Duration>,
) where
    F: Future<Output = Result<(), Box<dyn std::error::Error + Send + Sync>>>,
{
    let Some(limit) = head_timeout else {
        log_connection_end(connection.await);
        return;
    };
    tokio::pin!(connection);
    tokio::select! {
        // `biased`, so a connection that has already ended is seen as ended,
        // never mistaken for one still waiting for its first request.
        biased;
        result = &mut connection => log_connection_end(result),
        _ = first_request => log_connection_end(connection.await),
        () = tokio::time::sleep(limit) => tracing::debug!(
            "closing a connection that sent no complete request within the header-read timeout"
        ),
    }
}

/// Logs a connection that ended with an error, at `DEBUG`: a peer resetting
/// mid-request is routine, not a fault of the server.
fn log_connection_end(result: Result<(), Box<dyn std::error::Error + Send + Sync>>) {
    if let Err(error) = result {
        tracing::debug!(%error, "serving a connection ended");
    }
}

/// Whether an accept error concerns the one incoming connection (so the next
/// accept is worth trying at once) rather than the listener or the process,
/// such as running out of file descriptors, which recurs immediately.
fn is_connection_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
    )
}

/// Wraps the per-connection service so that the first request it serves fires
/// a signal. That lets [`serve`] bound the time from a connection opening to
/// its first request — for HTTP/1 and HTTP/2 alike, before hyper has told the
/// two apart — without bounding a long-lived request once it is under way.
#[derive(Clone)]
struct SignalFirstRequest<S> {
    inner: S,
    /// Taken and fired once, on the first request; shared behind a mutex so
    /// the clones made for concurrent HTTP/2 streams fire it only once.
    first: Arc<Mutex<Option<oneshot::Sender<()>>>>,
}

impl<S, R> tower::Service<R> for SignalFirstRequest<S>
where
    S: tower::Service<R>,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: R) -> Self::Future {
        if let Ok(mut first) = self.first.lock()
            && let Some(sender) = first.take()
        {
            let _ = sender.send(());
        }
        self.inner.call(request)
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroUsize, time::Duration};

    use axum::{Router, routing::get};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::oneshot,
        time::timeout,
    };

    use super::{ConnectionLimits, serve};

    /// Starts [`serve`] on an ephemeral port with a trivial router and the
    /// given limits, and returns the address and a sender that stops it.
    async fn start(limits: ConnectionLimits) -> (std::net::SocketAddr, oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let router = Router::new().route("/", get(|| async { "ok" }));
        let (stop, stopped) = oneshot::channel();
        tokio::spawn(async move {
            let _ = serve(listener, router, limits, async {
                let _ = stopped.await;
            })
            .await;
        });
        (addr, stop)
    }

    #[tokio::test]
    async fn a_connection_that_sends_its_headers_slowly_is_closed() {
        let (addr, _stop) = start(ConnectionLimits {
            header_read_timeout: Some(Duration::from_millis(300)),
            max_connections: NonZeroUsize::new(16).expect("positive"),
        })
        .await;

        // Open a connection and send only the start of a request, never the
        // blank line that ends the headers. With no header-read timeout this
        // would be held for ever; with one, the server closes it.
        let mut slow = TcpStream::connect(addr).await.expect("connects");
        slow.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n")
            .await
            .expect("writes a partial request");

        // The server closes the connection after the timeout: a read returns
        // 0 bytes (EOF). Allow generous slack over the 300 ms timeout.
        let mut buffer = [0u8; 16];
        let read = timeout(Duration::from_secs(5), slow.read(&mut buffer))
            .await
            .expect("the connection is closed, not held open")
            .expect("reading the closed connection");
        assert_eq!(read, 0, "the server closed the slow connection");
    }

    #[tokio::test]
    async fn a_connection_that_sends_nothing_is_closed() {
        let (addr, _stop) = start(ConnectionLimits {
            header_read_timeout: Some(Duration::from_millis(300)),
            max_connections: NonZeroUsize::new(16).expect("positive"),
        })
        .await;

        // Open a connection and send nothing at all. hyper has not yet read
        // enough to tell HTTP/1 from HTTP/2, so its own header-read timeout
        // never arms; the deadline in `serve` closes the connection anyway.
        let mut silent = TcpStream::connect(addr).await.expect("connects");

        let mut buffer = [0u8; 16];
        let read = timeout(Duration::from_secs(5), silent.read(&mut buffer))
            .await
            .expect("the connection is closed, not held open")
            .expect("reading the closed connection");
        assert_eq!(read, 0, "the server closed the silent connection");
    }

    #[tokio::test]
    async fn a_complete_request_is_served() {
        let (addr, _stop) = start(ConnectionLimits {
            header_read_timeout: Some(Duration::from_secs(5)),
            max_connections: NonZeroUsize::new(16).expect("positive"),
        })
        .await;

        let mut client = TcpStream::connect(addr).await.expect("connects");
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("writes a request");
        let mut response = String::new();
        timeout(Duration::from_secs(5), client.read_to_string(&mut response))
            .await
            .expect("a prompt response")
            .expect("reading the response");
        // Parse the status code out of the response, and check the body,
        // rather than put the bytes read from the socket into a panic
        // message (which a log-injection scan flags as a tainted value
        // reaching a log sink): `support/http.rs` reads the status the same
        // way.
        let status = response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok());
        let body_is_ok = response.trim_end().ends_with("ok");
        assert!(status == Some(200), "the request is served with 200");
        assert!(body_is_ok, "the response body is the handler's \"ok\"");
    }
}
