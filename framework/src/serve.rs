//! Serving HTTP connections for `serve`.
//!
//! `axum::serve` gives hyper no timer, so it imposes no timeout on reading a
//! request's headers and no cap on how many connections it serves: a client
//! that opens a connection and sends its headers slowly, or not at all,
//! holds a connection for ever, and enough of them hold the process
//! ([GHSA-xqv5-5mvh-x7qw], [ADR 0098]). This serves each connection through a
//! `hyper_util` builder restricted to HTTP/1 ([ADR 0123]), with a
//! [`TokioTimer`] and a header-read timeout, so a connection that has not sent
//! a complete request within that timeout is closed, and a kept-alive
//! connection that then sits idle is closed too. An accept-to-first-request
//! deadline backs up the timeout for the phase before hyper starts reading.
//! All of this runs behind a cap on how many connections run at once, and
//! keeps the graceful drain that
//! `axum::serve(...).with_graceful_shutdown(...)` gave.
//!
//! Nor does hyper bound how long a client may take over its answer: one that
//! asked for more than the kernel buffers, and read none of it, kept its
//! connection for ever too. A write that waits for its client is timed
//! ([`TimedWrites`], [ADR 0147]). What the kernel still holds of an answer once
//! hyper is done with a connection would count towards nothing, so the
//! connection counts until its client has taken that ([`closing`],
//! [ADR 0152]). What a client sends while nobody reads it is limited too, in
//! the kernel and in hyper ([ADR 0153]).
//!
//! And hyper closes a connection behind an answer that did not wait for all
//! of its request, though the client may still be sending: it would lose the
//! answer, so the close waits for it ([ADR 0149]).
//!
//! HTTP/2 is not served: once an HTTP/2 connection had sent its first request
//! it was held with no idle timeout, keeping its slot under the cap for ever
//! — the exhaustion [ADR 0098] meant to prevent. The API is REST and GraphQL
//! over request/response JSON, with no WebSocket or other upgrade, and sits
//! behind a TLS-terminating proxy that speaks HTTP/1 to it ([ADR 0123]).
//!
//! [GHSA-xqv5-5mvh-x7qw]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xqv5-5mvh-x7qw
//! [ADR 0098]: ../../docs/adr/0098-time-out-and-cap-connections-when-serving.md
//! [ADR 0123]: ../../docs/adr/0123-serve-http1-only.md
//! [ADR 0147]: ../../docs/adr/0147-close-a-connection-whose-client-takes-nothing.md
//! [ADR 0149]: ../../docs/adr/0149-hear-out-a-client-that-is-answered-early.md
//! [ADR 0152]: ../../docs/adr/0152-count-a-connection-until-its-client-has-its-answers.md
//! [ADR 0153]: ../../docs/adr/0153-hold-little-of-what-the-server-has-not-read.md

use std::{
    future::pending,
    net::SocketAddr,
    num::NonZeroUsize,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use axum::{
    Router,
    http::{HeaderValue, Request, Response, header::CONNECTION},
};
use http_body::Body;
use hyper_util::{
    rt::{TokioExecutor, TokioIo, TokioTimer},
    server::{conn::auto::Builder, graceful::GracefulShutdown},
    service::TowerToHyperService,
};
use platform::config::HttpConfig;
use socket2::SockRef;
use tokio::{
    net::{TcpListener, TcpSocket},
    sync::{Semaphore, oneshot},
    time::sleep,
};
use tokio_util::{
    sync::CancellationToken,
    task::{TaskTracker, task_tracker::TrackedFuture},
};
use tower::Service as _;

use crate::{
    closing,
    timed_writes::TimedWrites,
    unread::{self, Watched},
};

/// How long a stop waits for a client to do its part: to send the rest of
/// its request's headers, and at the end, to take the last answer.
const CLIENTS_PART: Duration = Duration::from_secs(5);

/// The most that the kernel holds of what a client sends, until the server
/// reads it. Linux makes room for more as the server reads more, 32 MiB with a
/// recent kernel, and a client that then takes none of its answers, so that the
/// server reads no more, fills that. So one connection sends no more than this
/// in a round trip, which is plenty for a proxy next to the server.
const MOST_UNREAD: usize = 256 * 1024;

/// About the most that hyper reads ahead, and that it gathers of an answer
/// before it writes: each connection keeps a buffer that has grown to 408 KiB
/// otherwise. A request whose headers have not ended by then gets a 431.
const MOST_GATHERED: usize = 64 * 1024;

/// The fewest connections that [`listen`] has wait for the server to accept
/// them: as many as `TcpListener::bind` leaves room for.
const FEWEST_WAITING: u32 = 128;

/// The most connections that [`listen`] has wait for the server to accept
/// them. Each may have sent [`MOST_UNREAD`] already, which nothing counts:
/// 128 MiB for all of them ([ADR 0163]).
///
/// [ADR 0163]: ../../docs/adr/0163-let-a-burst-of-connections-wait-to-be-accepted.md
const MOST_WAITING: u32 = 512;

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
    /// The most time that a write may wait for a client that takes nothing
    /// of its answer, before its connection is closed; `None` turns the
    /// limit off (`APP_WRITE_TIMEOUT_SECS`). An answer that is taken slowly
    /// is served to its end, however long that takes, if its client takes
    /// 256 KiB in that time, or about 2 MiB once it has read fast
    /// ([ADR 0147]). It is also how long a client has to take the end of its
    /// last answer.
    ///
    /// [ADR 0147]: ../../docs/adr/0147-close-a-connection-whose-client-takes-nothing.md
    pub write_timeout: Option<Duration>,
    /// The most connections served at once (`APP_MAX_CONNECTIONS`): once this
    /// many run, no more are accepted until one ends. On Linux, one ends once
    /// its client has taken its answers, of which the kernel holds 0.25 MiB at
    /// most until then ([ADR 0152]), as it does of what the server has not read
    /// ([ADR 0153]). So this also limits what it holds in all. [`listen`] has
    /// as many wait to be accepted, 128 at least and 512 at most ([ADR 0163]).
    ///
    /// [ADR 0152]: ../../docs/adr/0152-count-a-connection-until-its-client-has-its-answers.md
    /// [ADR 0153]: ../../docs/adr/0153-hold-little-of-what-the-server-has-not-read.md
    /// [ADR 0163]: ../../docs/adr/0163-let-a-burst-of-connections-wait-to-be-accepted.md
    pub max_connections: NonZeroUsize,
    /// The longest that a request takes (`APP_REQUEST_TIMEOUT_SECS`), which
    /// is how long a stop gives clients to take their answers, and 10 seconds
    /// more: 5 before it, for a new connection whose first request is still
    /// arriving, and 5 after it, for the last answer. A stop waits longer only
    /// for a request that still runs, such as one of a project's own routes,
    /// which have no limit on their time.
    pub stop_timeout: Duration,
}

impl From<&HttpConfig> for ConnectionLimits {
    fn from(config: &HttpConfig) -> Self {
        Self {
            header_read_timeout: config.header_read_timeout,
            write_timeout: config.write_timeout,
            max_connections: config.max_connections,
            stop_timeout: config.request_timeout,
        }
    }
}

/// Listens on `addr` for [`serve`], as `TcpListener::bind` does, with room for
/// as many connections that the server has not accepted yet as it serves at
/// once, `max_connections`, 128 at least and 512 at most. Past that room, Linux
/// drops each new connection without a word, and its client tries again a
/// second later, so a burst of them would wait a second for answers that take
/// a millisecond. `TcpListener::bind` leaves room for 128, whatever the cap,
/// and a proxy that opens its connections again after a restart fills that.
/// Linux takes the lower of this and `net.core.somaxconn`, 4,096 by default
/// since Linux 5.4 ([ADR 0163]). Each connection that waits holds
/// [`MOST_UNREAD`] at most of what its client sent, from the first, as
/// [`serve`] has it hold, whatever the system's default.
///
/// # Errors
///
/// When the socket cannot be made or bound, as where another process listens
/// on `addr`.
///
/// # Panics
///
/// Outside a Tokio runtime, as `TcpListener::bind` does.
///
/// [ADR 0163]: ../../docs/adr/0163-let-a-burst-of-connections-wait-to-be-accepted.md
pub fn listen(addr: SocketAddr, max_connections: NonZeroUsize) -> std::io::Result<TcpListener> {
    let socket = match addr {
        SocketAddr::V4(_) => TcpSocket::new_v4()?,
        SocketAddr::V6(_) => TcpSocket::new_v6()?,
    };
    // As `TcpListener::bind` does, so that a server starts again at once on the
    // port that it has just left, where the connections that it closed linger
    // for a minute. On Windows it would let another process take the port, so
    // it is left off there, as tokio leaves it.
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    // Before any connection comes, rather than once `serve` starts: what
    // comes between holds the system's default, which may be far more.
    hold_little_unread(SockRef::from(&socket));
    socket.bind(addr)?;
    socket.listen(waiting(max_connections))
}

/// How many connections [`listen`] has wait to be accepted, for a server that
/// serves `max_connections` at once.
fn waiting(max_connections: NonZeroUsize) -> u32 {
    u32::try_from(max_connections.get())
        .unwrap_or(u32::MAX)
        .clamp(FEWEST_WAITING, MOST_WAITING)
}

/// Serves HTTP on `listener` until `shutdown` resolves. From then on it
/// accepts no connection and closes the idle ones, and returns once the
/// requests in flight have ended and their clients have taken the answers. It
/// waits for each request, however long that runs, and gives the clients
/// [`limits.stop_timeout`](ConnectionLimits::stop_timeout) and 10 seconds.
///
/// A connection that has not sent a complete request within
/// [`limits.header_read_timeout`](ConnectionLimits::header_read_timeout) is
/// closed, so a client that sends its headers slowly, or not at all, is
/// dropped rather than held for ever; so is one whose client takes nothing
/// of its answer for
/// [`limits.write_timeout`](ConnectionLimits::write_timeout); and at most
/// [`limits.max_connections`](ConnectionLimits::max_connections) are served
/// at once, so a flood of slow connections cannot exhaust the process's
/// memory or file descriptors. `shutdown` is the caller's signal that it has
/// begun to stop — for `serve`, after it has drained — as the future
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

    // Serve HTTP/1 only, so no connection speaks HTTP/2: once an HTTP/2
    // connection has sent its first request it has no idle timeout, and would
    // keep its slot below for ever ([ADR 0123], [GHSA-xqv5-5mvh-x7qw]).
    // `http1_only` takes effect with `serve_connection`, used below, not the
    // `_with_upgrades` form; with the protocol fixed the builder skips its
    // untimed protocol-detection read and arms the header-read timeout at once.
    let mut builder = Builder::new(TokioExecutor::new()).http1_only();
    // The header-read timeout needs a timer set, or it panics; set one whether
    // or not the timeout is on.
    builder.http1().timer(TokioTimer::new());
    // Pass the option as it is: `None` turns the timeout off, where skipping
    // the call would instead leave hyper's built-in 30-second default on. This
    // bounds a request head, and the idle between kept-alive requests; the
    // deadline below bounds the time until the first request.
    builder
        .http1()
        .header_read_timeout(limits.header_read_timeout)
        .max_buf_size(MOST_GATHERED);
    hold_little_unread(SockRef::from(&listener));

    let graceful = GracefulShutdown::new();
    let connections = Arc::new(Semaphore::new(limits.max_connections.get()));
    let open = TaskTracker::new();
    let requests = TaskTracker::new();
    let too_late = CancellationToken::new();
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
                        // Pause before retrying, but still stop promptly if
                        // told to meanwhile, rather than hold the stop open.
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_secs(1)) => continue,
                            () = &mut shutdown => break,
                        }
                    }
                };
                hold_little_unread(SockRef::from(&stream));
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
                let still_sending = Arc::<AtomicBool>::default();
                let tower_service = WatchedRequests {
                    inner: tower_service,
                    first: Arc::new(Mutex::new(Some(signal))),
                    running: requests.clone(),
                    still_sending: still_sending.clone(),
                };
                let (stream, left) = TimedWrites::accepted(stream, limits.write_timeout);
                let connection = builder.serve_connection(
                    TokioIo::new(stream),
                    TowerToHyperService::new(tower_service),
                );
                let watched = graceful.watch(connection.into_owned());
                let head_timeout = limits.header_read_timeout;
                let too_late = too_late.clone();
                tokio::spawn(serve_connection(
                    watched,
                    first_request,
                    head_timeout,
                    too_late,
                    still_sending.clone(),
                ));
                // In a task of its own, so that it runs whatever ends that one,
                // a handler that panics too.
                open.spawn(async move {
                    // hyper is done with the connection by then, and its
                    // client may not be.
                    if let Ok(left) = left.await {
                        closing::close(left, still_sending.load(Ordering::Relaxed)).await;
                    }
                    // Freed for the next connection once this one ends.
                    drop(permit);
                });
            }
            () = &mut shutdown => break,
        }
    }

    // Stop accepting, and wait for the requests in flight to finish, as the
    // graceful shutdown of `axum::serve` did. That waited for their clients
    // too, without a limit, so one that took its answer slowly, or not at
    // all, held the process until whoever had told it to stop killed it.
    drop(listener);
    requests.close();
    open.close();
    let clients_had_their_time = async {
        sleep(CLIENTS_PART).await;
        // No request begins from here on.
        too_late.cancel();
        sleep(limits.stop_timeout).await;
        requests.wait().await;
        sleep(CLIENTS_PART).await;
    };
    let all_have_ended = async {
        graceful.shutdown().await;
        open.wait().await;
    };
    tokio::select! {
        () = all_have_ended => {}
        () = clients_had_their_time => tracing::info!(
            connections = limits.max_connections.get() - connections.available_permits(),
            "stopping with connections still open"
        ),
    }
    Ok(())
}

/// Has the kernel hold [`MOST_UNREAD`] at most for a connection. It takes this
/// over from its listener, and has it from the start then: set later, it would
/// leave the client half as much to send in a round trip. A connection that
/// came before the listener had this gets it by itself.
fn hold_little_unread(socket: SockRef<'_>) {
    // Linux doubles it, for what it keeps beside the bytes themselves.
    let size = if cfg!(target_os = "linux") {
        MOST_UNREAD / 2
    } else {
        MOST_UNREAD
    };
    if let Err(error) = socket.set_recv_buffer_size(size) {
        tracing::debug!(%error, "limiting what the kernel holds of requests failed");
    }
}

/// Drives one connection, closing it if it sends no complete request within
/// `head_timeout`, or before a stop finds it `too_late`. Both cover the phase
/// before the first request, so a silent connection is dropped rather than
/// held, backing up hyper's own header-read timeout. Once a request arrives
/// (signalled through `first_request`) the connection is served to its end
/// with no further deadline, so a long-lived response is not cut off; an idle
/// kept-alive connection is then closed by hyper: by its header-read timeout,
/// or as a stop begins.
///
/// A request that hyper cannot read, such as one with too long headers, it
/// answers itself, and ends the connection. More of it may come, so its client
/// is `still_sending`, as one is that a handler answers early.
async fn serve_connection<F>(
    connection: F,
    first_request: oneshot::Receiver<()>,
    head_timeout: Option<Duration>,
    too_late: CancellationToken,
    still_sending: Arc<AtomicBool>,
) where
    F: Future<Output = Result<(), Box<dyn std::error::Error + Send + Sync>>>,
{
    let head_timeout = async {
        match head_timeout {
            Some(limit) => sleep(limit).await,
            None => pending().await,
        }
    };
    tokio::pin!(connection);
    let ended = tokio::select! {
        // `biased`, so a connection that has already ended is seen as ended,
        // never mistaken for one still waiting for its first request.
        biased;
        ended = &mut connection => ended,
        _ = first_request => connection.await,
        () = head_timeout => {
            tracing::debug!(
                "closing a connection that sent no complete request within the header-read timeout"
            );
            return;
        }
        () = too_late.cancelled() => {
            tracing::debug!(
                "closing a connection that had sent no complete request 5 seconds into the stop"
            );
            return;
        }
    };
    if let Err(error) = ended {
        // At `DEBUG`: a peer resetting mid-request is routine, not a fault of
        // the server.
        tracing::debug!(%error, "serving a connection ended");
        if error
            .downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_parse)
        {
            still_sending.store(true, Ordering::Relaxed);
        }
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
/// its first request without bounding a long-lived request once it is under
/// way. It also counts the requests that run, for which a stop waits, and
/// closes the connection behind one that is answered early.
#[derive(Clone)]
struct WatchedRequests<S> {
    inner: S,
    /// Taken and fired once, on the first request; shared behind a mutex so
    /// that the per-request service clones on a kept-alive HTTP/1 connection
    /// fire it only once.
    first: Arc<Mutex<Option<oneshot::Sender<()>>>>,
    /// Of every connection. A request counts until its answer begins, or its
    /// client has gone.
    running: TaskTracker,
    /// Has the connection hear its client out as it closes.
    still_sending: Arc<AtomicBool>,
}

impl<S, B, T> tower::Service<Request<B>> for WatchedRequests<S>
where
    S: tower::Service<Request<Watched<B>>, Response = Response<T>>,
    S::Future: Send + 'static,
    B: Body + Send + Unpin + 'static,
    T: Send,
{
    type Response = S::Response;
    type Error = S::Error;
    type Future =
        TrackedFuture<Pin<Box<dyn Future<Output = Result<Response<T>, S::Error>> + Send>>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<B>) -> Self::Future {
        if let Ok(mut first) = self.first.lock()
            && let Some(sender) = first.take()
        {
            let _ = sender.send(());
        }
        let (request, rest) = unread::watch(request);
        let answer = self.inner.call(request);
        let still_sending = self.still_sending.clone();
        self.running.track_future(Box::pin(async move {
            // Its future is dropped with this, and with it what it held.
            let mut answer = answer.await?;
            if rest.still_comes().await {
                still_sending.store(true, Ordering::Relaxed);
                // Nobody sends another request on it then, and hyper closes
                // it even if the rest comes in this moment.
                let close = HeaderValue::from_static("close");
                answer.headers_mut().insert(CONNECTION, close);
            }
            Ok(answer)
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::{Ipv6Addr, SocketAddr},
        num::NonZeroUsize,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use axum::{
        Router,
        body::Bytes,
        http::StatusCode,
        routing::{get, post},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        sync::{Notify, Semaphore, oneshot},
        task::JoinHandle,
        time::{Instant, timeout},
    };

    use super::{ConnectionLimits, MOST_GATHERED, listen, serve, waiting};

    /// Limits that no test here reaches, but for those that it changes.
    const LIMITS: ConnectionLimits = ConnectionLimits {
        header_read_timeout: Some(Duration::from_secs(5)),
        write_timeout: Some(Duration::from_secs(5)),
        max_connections: NonZeroUsize::new(16).expect("positive"),
        stop_timeout: Duration::from_secs(5),
    };
    const ONE: NonZeroUsize = NonZeroUsize::MIN;

    /// Starts [`serve`] on an ephemeral port with a trivial router and the
    /// given limits, and returns the address and a sender that stops it.
    async fn start(limits: ConnectionLimits) -> (SocketAddr, oneshot::Sender<()>) {
        start_with(Router::new().route("/", get(|| async { "ok" })), limits).await
    }

    async fn start_with(
        router: Router,
        limits: ConnectionLimits,
    ) -> (SocketAddr, oneshot::Sender<()>) {
        let (addr, stop, _) = start_to_stop(router, limits).await;
        (addr, stop)
    }

    /// The same, and the task that ends once the server has stopped.
    async fn start_to_stop(
        router: Router,
        limits: ConnectionLimits,
    ) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let (stop, stopped) = oneshot::channel();
        let serving = tokio::spawn(async move {
            let _ = serve(listener, router, limits, async {
                let _ = stopped.await;
            })
            .await;
        });
        (addr, stop, serving)
    }

    #[tokio::test]
    async fn a_connection_that_sends_its_headers_slowly_is_closed() {
        let (addr, _stop) = start(ConnectionLimits {
            header_read_timeout: Some(Duration::from_millis(300)),
            ..LIMITS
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
            ..LIMITS
        })
        .await;

        // Open a connection and send nothing at all. Whether hyper's own
        // header-read timeout or the accept-to-first-request deadline in
        // `serve` closes it first, a silent connection is closed, not held.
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
        let (addr, _stop) = start(LIMITS).await;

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

    #[tokio::test]
    async fn an_http2_client_gets_no_http2_session() {
        let (addr, _stop) = start(LIMITS).await;

        // The connection preface a prior-knowledge HTTP/2 client sends first,
        // then an empty SETTINGS frame (length 0, type 0x4, stream 0). An
        // HTTP/1-only server reads the preface as a request line it cannot
        // honour and answers over HTTP/1 (or closes the connection); it never
        // speaks HTTP/2, so a client cannot open a connection, send one
        // request and then hold it — and its connection-cap slot — idle for
        // ever ([GHSA-xqv5-5mvh-x7qw]). The auto-detecting builder used to
        // answer the preface with an HTTP/2 SETTINGS frame.
        let mut client = TcpStream::connect(addr).await.expect("connects");
        client
            .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00")
            .await
            .expect("writes the HTTP/2 client preface");

        // An HTTP/2 server's first frame is a SETTINGS frame, whose fourth
        // byte (the frame type) is 0x4; an HTTP/1 reply begins "HTTP/".
        let mut buffer = [0u8; 16];
        let read = timeout(Duration::from_secs(5), client.read(&mut buffer))
            .await
            .expect("a prompt reply or a close")
            .expect("reading the reply");
        let spoke_http2 = read >= 4 && buffer[3] == 0x04;
        assert!(
            !spoke_http2,
            "the server must not establish an HTTP/2 session"
        );
    }

    #[tokio::test]
    async fn the_connection_cap_bounds_how_many_are_served_at_once() {
        // A router whose one handler tells the test when a request is being
        // served — so the test knows the permit is held — then waits to be
        // released. With one permit, a second request cannot be served until
        // the first ends.
        let serving = Arc::new(Notify::new());
        let gate = Arc::new(Semaphore::new(0));
        let (serving_h, gate_h) = (serving.clone(), gate.clone());
        let router = Router::new().route(
            "/",
            get(move || {
                let serving = serving_h.clone();
                let gate = gate_h.clone();
                async move {
                    serving.notify_one();
                    // Hold the connection, and its permit, until the test opens
                    // the gate; once open it stays open, so a later request is
                    // not held by it.
                    let _gate = gate.acquire_owned().await.expect("the gate opens");
                    "ok"
                }
            }),
        );
        let limits = ConnectionLimits {
            max_connections: ONE,
            ..LIMITS
        };
        let (addr, _stop) = start_with(router, limits).await;

        // The first connection takes the one permit and holds it in its
        // handler until released; `Connection: close` frees the permit the
        // moment the handler returns.
        let mut first = TcpStream::connect(addr).await.expect("connects");
        first
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("writes the first request");
        timeout(Duration::from_secs(5), serving.notified())
            .await
            .expect("the first request reaches its handler");

        // A second connection sends a complete request, but with the only
        // permit held it is not served, so no response arrives.
        let mut second = TcpStream::connect(addr).await.expect("connects");
        second
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("writes the second request");
        let mut byte = [0u8; 1];
        let early = timeout(Duration::from_millis(500), second.read(&mut byte)).await;
        assert!(
            early.is_err(),
            "the second connection is not served while the cap is full"
        );

        // Open the gate: the first handler returns, its connection closes and
        // its permit frees, so the second connection is served.
        gate.add_permits(16);
        let mut response = String::new();
        timeout(Duration::from_secs(5), second.read_to_string(&mut response))
            .await
            .expect("the second connection is served once a permit frees")
            .expect("reading the response");
        let status = response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok());
        assert!(
            status == Some(200),
            "the second connection gets a 200 once a permit frees"
        );
    }

    #[tokio::test]
    async fn an_idle_kept_alive_connection_is_closed_and_frees_its_slot() {
        let (addr, _stop) = start(ConnectionLimits {
            header_read_timeout: Some(Duration::from_millis(300)),
            max_connections: ONE,
            ..LIMITS
        })
        .await;

        // The first connection sends one request and keeps the connection
        // alive (no `Connection: close`), then goes idle while holding the one
        // permit. The server must still close it once it sits idle past the
        // header-read timeout — the same slot-holding attack as over HTTP/2,
        // which hyper's header-read timeout bounds on HTTP/1.
        let mut idle = TcpStream::connect(addr).await.expect("connects");
        idle.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .expect("writes a keep-alive request");
        let mut answer = [0u8; 256];
        let answered = timeout(Duration::from_secs(5), idle.read(&mut answer))
            .await
            .expect("the first request is answered")
            .expect("reading the first answer");
        assert!(
            answered > 0,
            "the first request is answered and the connection stays open"
        );

        // A second connection can be served only once the idle one is closed
        // and its permit freed.
        let mut next = TcpStream::connect(addr).await.expect("connects");
        next.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("writes a request");
        let mut response = String::new();
        timeout(Duration::from_secs(5), next.read_to_string(&mut response))
            .await
            .expect("the second connection is served once the idle one frees the slot")
            .expect("reading the response");
        let status = response
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok());
        assert!(
            status == Some(200),
            "the second connection is served after the idle one is closed"
        );
    }

    /// More bytes than the kernel buffers at both ends of a connection.
    const LARGE: usize = 32 << 20;

    fn router_with_a_large_answer() -> Router {
        Router::new()
            .route("/", get(|| async { "ok" }))
            .route("/large", get(|| async { vec![0_u8; LARGE] }))
    }

    /// Its handler says that it runs, and answers once the gate opens.
    fn router_that_waits(serving: &Arc<Notify>, gate: &Arc<Notify>) -> Router {
        let (serving, gate) = (serving.clone(), gate.clone());
        let handler = move || async move {
            serving.notify_one();
            gate.notified().await;
            "ok"
        };
        Router::new().route("/", get(handler))
    }

    /// Sends a request for a large answer, and reads none of it.
    async fn ask_and_read_nothing(addr: SocketAddr) -> TcpStream {
        let mut deaf = TcpStream::connect(addr).await.expect("connects");
        deaf.write_all(b"GET /large HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .expect("writes a request");
        deaf
    }

    /// Answers what comes to `/` before it reads any of it.
    fn router_that_refuses() -> Router {
        Router::new().route("/", post(|| async { (StatusCode::FORBIDDEN, "no") }))
    }

    /// Sends a request to it, or a part of one, and reads the answer.
    async fn ask_and_be_refused(client: &mut TcpStream, rest: &str) -> String {
        let request = format!("POST / HTTP/1.1\r\nHost: localhost\r\n{rest}");
        let written = client.write_all(request.as_bytes()).await;
        written.expect("writes it");
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\nno") {
            let read = soon(client.read_buf(&mut answer)).await;
            assert_ne!(read.expect("reading the answer"), 0, "it closed");
        }
        String::from_utf8(answer).expect("text")
    }

    const CLOSES: &str = "\r\nconnection: close\r\n";

    #[tokio::test]
    async fn a_client_that_sends_all_of_its_request_first_gets_an_early_answer() {
        let (addr, _stop) = start_with(router_that_refuses(), LIMITS).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let head = format!("POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: {LARGE}\r\n\r\n");
        client.write_all(head.as_bytes()).await.expect("writes it");

        let sent = soon(client.write_all(&vec![0; LARGE])).await;

        sent.expect("the server takes what it does not need");
        let mut answer = String::new();
        let read = soon(client.read_to_string(&mut answer)).await;
        read.expect("reading the answer, to the end of the connection");
        assert!(answer.starts_with("HTTP/1.1 403 "), "another answer");
        assert!(answer.contains(CLOSES), "it does not say what follows");
        assert!(answer.ends_with("\r\n\r\nno"), "more or less than that");
    }

    /// hyper answers it, and no handler does.
    #[tokio::test]
    async fn a_client_whose_headers_are_far_too_long_gets_the_answer() {
        let (addr, _stop) = start(LIMITS).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let start = b"GET / HTTP/1.1\r\nHost: localhost\r\nX-Long: ";
        client.write_all(start).await.expect("writes it");

        let sent = soon(client.write_all(&vec![b'x'; LARGE])).await;

        sent.expect("the server takes what it does not need");
        let mut answer = String::new();
        let read = soon(client.read_to_string(&mut answer)).await;
        read.expect("reading the answer, to the end of the connection");
        assert!(answer.starts_with("HTTP/1.1 431 "), "another answer");
        assert!(answer.contains(CLOSES), "it does not say what follows");
    }

    /// Each comes in one piece, as from most clients, and is not worth a new
    /// connection.
    #[tokio::test]
    async fn a_small_request_that_is_refused_keeps_its_connection() {
        let (addr, _stop) = start_with(router_that_refuses(), LIMITS).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let sized = "Content-Length: 3\r\n\r\nabc";
        let chunked = "Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";

        for rest in [sized, chunked, sized, chunked] {
            let answer = ask_and_be_refused(&mut client, rest).await;
            assert!(!answer.contains(CLOSES), "{rest:?} ends it");
        }
    }

    /// It may be another client's, from a proxy that took the first request
    /// for sent, and its start would be taken for the rest of that one.
    #[tokio::test(start_paused = true)]
    async fn what_comes_behind_an_early_answer_is_no_request() {
        let serving = Arc::new(Notify::new());
        let gate = Arc::new(Notify::new());
        let limits = ConnectionLimits {
            header_read_timeout: None,
            ..LIMITS
        };
        let (addr, _stop) = start_with(router_that_waits(&serving, &gate), limits).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let first = b"GET / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 3\r\n\r\n";
        client.write_all(first).await.expect("writes a request");
        soon(serving.notified()).await;
        gate.notify_one();
        let mut answer = String::new();
        let read = soon(client.read_to_string(&mut answer)).await;
        read.expect("reading the answer, to its end");
        assert!(answer.contains(CLOSES), "it does not say what follows");

        let next = b"abcGET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
        client.write_all(next).await.expect("the server takes it");

        let served = timeout(Duration::from_secs(60), serving.notified()).await;
        assert!(served.is_err(), "it was taken for one");
    }

    #[tokio::test]
    async fn a_client_that_waits_to_be_asked_for_its_request_is_not() {
        let (addr, _stop) = start_with(router_that_refuses(), LIMITS).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let start = b"POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 3\r\n\
                      Expect: 100-continue\r\n\r\n";
        client.write_all(start).await.expect("writes it");

        let mut answer = String::new();
        let read = soon(client.read_to_string(&mut answer)).await;

        read.expect("reading the answer, to its end");
        assert!(answer.starts_with("HTTP/1.1 403 "), "another answer");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_until_a_client_has_finished_its_refused_request() {
        let limits = ConnectionLimits {
            header_read_timeout: None,
            ..LIMITS
        };
        let (addr, stop, stopped) = start_to_stop(router_that_refuses(), limits).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        ask_and_be_refused(&mut client, "Content-Length: 3\r\n\r\na").await;
        let began = Instant::now();

        stop.send(()).expect("the server runs");
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!stopped.is_finished(), "it left the client behind");
        client.write_all(b"bc").await.expect("writes the rest");
        drop(client);

        soon(stopped).await.expect("no panic");
        assert_eq!(began.elapsed().as_secs(), 3);
    }

    /// It is dropped then, with what its handler was doing.
    #[tokio::test]
    async fn a_request_that_nobody_reads_ends_when_its_client_goes() {
        let serving = Arc::new(Notify::new());
        let router = router_that_waits(&serving, &Arc::default());
        let (addr, stop, stopped) = start_to_stop(router, LIMITS).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let request = b"GET / HTTP/1.1\r\nHost: localhost\r\n\
                        Transfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
        client.write_all(request).await.expect("writes it");
        soon(serving.notified()).await;

        drop(client);

        stop.send(()).expect("the server runs");
        soon(stopped).await.expect("no request is waited for");
    }

    // Where the clock is paused, it jumps to the next limit once everything
    // waits, so no limit may be on that the test is not about.

    /// What `work` gives, unless that takes more than 5 seconds in real time,
    /// however the clock runs.
    async fn soon<T>(work: impl Future<Output = T>) -> T {
        let (sender, over) = oneshot::channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            drop(sender);
        });
        tokio::select! {
            done = work => done,
            _ = over => panic!("it takes too long"),
        }
    }

    /// The kernel's own limit goes by real time, so it is not what ends the
    /// connection here.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_takes_nothing_of_its_answer_frees_its_slot() {
        let limits = ConnectionLimits {
            header_read_timeout: None,
            write_timeout: Some(Duration::from_secs(3600)),
            max_connections: ONE,
            ..LIMITS
        };
        let (addr, _stop) = start_with(router_with_a_large_answer(), limits).await;

        let began = Instant::now();
        let _deaf = ask_and_read_nothing(addr).await;

        // Served only once the first connection has given its slot back.
        let mut next = TcpStream::connect(addr).await.expect("connects");
        next.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("writes a request");
        let mut response = String::new();
        let read = soon(next.read_to_string(&mut response)).await;
        read.expect("reading the response");
        assert!(
            response.starts_with("HTTP/1.1 200"),
            "the next connection gets its answer"
        );
        assert_eq!(began.elapsed().as_secs(), 3600, "the limit counts once");
    }

    /// Less than the kernel takes of an answer at once, so that the server has
    /// written all of it, and more than this client's own kernel takes.
    #[cfg(target_os = "linux")]
    const WRITTEN_AT_ONCE: usize = 100_000;

    /// Asks for that much, and reads nothing.
    #[cfg(target_os = "linux")]
    async fn ask_for_what_is_written_at_once(addr: SocketAddr, path: &str) -> TcpStream {
        let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
        socket.set_recv_buffer_size(4096).expect("a small buffer");
        let mut client = socket.connect(addr).await.expect("connects");
        let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let sent = client.write_all(request.as_bytes()).await;
        sent.expect("writes a request");
        client
    }

    /// Routes that answer with that much, behind each of which hyper is done
    /// with the connection for a reason of its own.
    #[cfg(target_os = "linux")]
    fn router_with_answers_written_at_once() -> Router {
        use axum::{body::Body, http::header::CONNECTION};
        use http_body_util::Channel;

        let all = || Bytes::from_static(&[0; WRITTEN_AT_ONCE]);
        let breaks_off = move || async move {
            let (mut sender, body) = Channel::<_, axum::Error>::new(1);
            tokio::spawn(async move {
                let _ = sender.send_data(all()).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                sender.abort(axum::Error::new("the rest is gone"));
            });
            Body::new(body)
        };
        Router::new()
            .route("/", get(|| async { "ok" }))
            .route(
                "/closes",
                get(move || async move { ([(CONNECTION, "close")], all()) }),
            )
            .route("/idles", get(move || async move { all() }))
            .route("/breaks-off", get(breaks_off))
            .route("/panics", get(panics))
    }

    /// Without the layer that turns a panic into an answer, hyper's own task
    /// ends with it.
    #[cfg(target_os = "linux")]
    async fn panics() {
        panic!("as this route does")
    }

    /// However hyper came to be done with it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_connection_keeps_its_slot_until_its_client_has_the_answer() {
        let and_panics = "/idles HTTP/1.1\r\nHost: localhost\r\n\r\nGET /panics";
        for path in ["/closes", "/idles", "/breaks-off", and_panics] {
            let limits = ConnectionLimits {
                header_read_timeout: Some(Duration::from_millis(200)),
                max_connections: ONE,
                ..LIMITS
            };
            let (addr, _stop) = start_with(router_with_answers_written_at_once(), limits).await;
            let mut slow = ask_for_what_is_written_at_once(addr, path).await;
            slow.readable().await.expect("the server answers");

            let mut next = TcpStream::connect(addr).await.expect("connects");
            next.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await
                .expect("writes a request");
            let mut response = String::new();
            let too_soon = Duration::from_millis(600);
            let served = timeout(too_soon, next.read_to_string(&mut response)).await;
            assert!(served.is_err(), "{path}: another had the slot");

            let mut answer = Vec::new();
            let read = timeout(Duration::from_secs(4), slow.read_to_end(&mut answer)).await;
            read.expect("the server ends it").expect("no reset");
            assert!(answer.len() > WRITTEN_AT_ONCE, "{path}: it was cut off");
            let served = timeout(Duration::from_secs(4), next.read_to_string(&mut response)).await;
            served.expect("the slot is free").expect("no reset");
            assert!(response.ends_with("ok"), "{path}: another got no answer");
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_stop_waits_until_its_clients_have_their_answers() {
        let router = router_with_answers_written_at_once();
        let (addr, stop, stopped) = start_to_stop(router, LIMITS).await;
        let mut slow = ask_for_what_is_written_at_once(addr, "/closes").await;
        slow.readable().await.expect("the server answers");

        stop.send(()).expect("the server runs");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!stopped.is_finished(), "it left a client behind");

        let mut answer = Vec::new();
        let read = slow.read_to_end(&mut answer).await;
        read.expect("no reset");
        assert!(answer.len() > WRITTEN_AT_ONCE, "it was cut off");
        soon(stopped).await.expect("no panic");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_for_a_request_that_runs_however_long_it_takes() {
        let serving = Arc::new(Notify::new());
        let gate = Arc::new(Notify::new());
        let limits = ConnectionLimits {
            header_read_timeout: None,
            ..LIMITS
        };
        let router = router_that_waits(&serving, &gate);
        let (addr, stop, stopped) = start_to_stop(router, limits).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .expect("writes a request");
        soon(serving.notified()).await;

        stop.send(()).expect("the server runs");
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert!(!stopped.is_finished(), "it left a request behind");
        gate.notify_one();

        let mut response = String::new();
        let read = soon(client.read_to_string(&mut response)).await;
        read.expect("the connection closes after its answer");
        assert!(response.ends_with("ok"), "the request gets its answer");
        soon(stopped).await.expect("no panic");
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_gives_a_client_that_takes_nothing_the_limit_and_10_seconds() {
        let limits = ConnectionLimits {
            header_read_timeout: None,
            write_timeout: None,
            stop_timeout: Duration::from_secs(30),
            ..LIMITS
        };
        let (addr, stop, stopped) = start_to_stop(router_with_a_large_answer(), limits).await;
        let mut deaf = ask_and_read_nothing(addr).await;
        soon(deaf.readable()).await.expect("the server answers");

        let began = Instant::now();
        stop.send(()).expect("the server runs");
        soon(stopped).await.expect("no panic");
        assert_eq!(began.elapsed().as_secs(), 40);

        // The client may still take the rest, until the process ends.
        let mut answer = Vec::new();
        let read = soon(deaf.read_to_end(&mut answer)).await;
        read.expect("reading the answer");
        assert!(answer.len() > LARGE, "the answer was cut off");
    }

    /// How long a server is given to read what a client has sent. It closes a
    /// connection from which it has read nothing as a stop begins, and nothing
    /// shows when it has read: where the machine is slow, a later try gives it
    /// longer.
    const TRIES: [Duration; 3] = [
        Duration::from_millis(100),
        Duration::from_secs(1),
        Duration::from_secs(5),
    ];

    /// Tells a server to stop that has had `time_to_read` for the first half
    /// of a request's headers.
    async fn stop_halfway_through_the_headers(
        router: Router,
        time_to_read: Duration,
    ) -> (TcpStream, JoinHandle<()>) {
        let limits = ConnectionLimits {
            header_read_timeout: None,
            ..LIMITS
        };
        let (addr, stop, stopped) = start_to_stop(router, limits).await;
        let mut client = TcpStream::connect(addr).await.expect("connects");
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n")
            .await
            .expect("writes the start of a request");
        tokio::time::sleep(time_to_read).await;
        stop.send(()).expect("the server runs");
        (client, stopped)
    }

    #[tokio::test]
    async fn a_stop_waits_for_a_request_whose_headers_were_still_arriving() {
        for time_to_read in TRIES {
            let serving = Arc::new(Notify::new());
            let gate = Arc::new(Notify::new());
            let router = router_that_waits(&serving, &gate);
            let (mut client, stopped) =
                stop_halfway_through_the_headers(router, time_to_read).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = client.write_all(b"\r\n").await;
            let begins = timeout(Duration::from_secs(1), serving.notified()).await;
            if begins.is_err() {
                continue;
            }

            tokio::time::pause();
            tokio::time::sleep(Duration::from_secs(3600)).await;
            assert!(!stopped.is_finished(), "it left a request behind");
            gate.notify_one();
            let mut response = String::new();
            let read = soon(client.read_to_string(&mut response)).await;
            read.expect("the connection closes after its answer");
            assert!(response.ends_with("ok"), "the request gets its answer");
            soon(stopped).await.expect("no panic");
            return;
        }
        panic!("the request never began");
    }

    #[tokio::test]
    async fn a_stop_waits_5_seconds_for_the_rest_of_the_headers() {
        for time_to_read in TRIES {
            let router = Router::new().route("/", get(|| async { "ok" }));
            let (mut client, stopped) =
                stop_halfway_through_the_headers(router, time_to_read).await;
            tokio::time::pause();
            let began = Instant::now();
            soon(stopped).await.expect("no panic");
            let took = began.elapsed().as_secs();
            if took == 0 {
                tokio::time::resume();
                continue;
            }

            assert_eq!(took, 5);
            let mut response = String::new();
            let read = soon(client.read_to_string(&mut response)).await;
            assert_eq!(read.expect("the connection is closed"), 0);
            return;
        }
        panic!("the server never waited for the headers");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_server_takes_little_of_an_answer_that_its_client_does_not() {
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

        use axum::body::Body;
        use http_body_util::Channel;

        use crate::timed_writes::kernel::MOST_UNSENT;

        const PIECE: &[u8] = &[0; 64 * 1024];
        let taken = Arc::new(AtomicUsize::new(0));
        let taken_h = taken.clone();
        let router = Router::new().route(
            "/large",
            get(move || async move {
                let (mut sender, body) = Channel::<_, axum::Error>::new(1);
                tokio::spawn(async move {
                    while sender.send_data(Bytes::from_static(PIECE)).await.is_ok() {
                        taken_h.fetch_add(PIECE.len(), SeqCst);
                    }
                });
                Body::new(body)
            }),
        );
        let (addr, _stop) = start_with(router, LIMITS).await;

        let _deaf = ask_and_read_nothing(addr).await;

        let mut before = 0;
        let stands_still = async {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let now = taken.load(SeqCst);
                if now > 0 && now == before {
                    break now;
                }
                before = now;
            }
        };
        let taken = timeout(Duration::from_secs(5), stands_still)
            .await
            .expect("it ends once the buffers are full");
        // What hyper gathers, and the buffer that the client's kernel fills,
        // are beside it. Linux took 4 MiB more without a limit.
        let most = MOST_UNSENT as usize + 1024 * 1024;
        assert!(taken <= most, "{taken} bytes were taken");
    }

    /// Linux gives a client that sends a lot more and more room for that. Once
    /// the client takes no more answers, the server reads no more, and what the
    /// client sends then would fill that room.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_server_holds_little_of_what_it_does_not_read() {
        use axum::body::Body;
        use http_body_util::BodyExt as _;
        use socket2::SockRef;

        use super::MOST_UNREAD;

        let reads_it_all = post(|mut body: Body| async move {
            while body.frame().await.is_some() {}
            "read"
        });
        let router = router_with_a_large_answer().route("/upload", reads_it_all);
        let (addr, _stop) = start_with(router, LIMITS).await;
        // Here before the server has begun, so not limited by its listener.
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let large = vec![0; LARGE];
        let head =
            format!("POST /upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: {LARGE}\r\n\r\n");
        client.write_all(head.as_bytes()).await.expect("writes it");
        soon(client.write_all(&large)).await.expect("writes it");
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\nread") {
            let read = soon(client.read_buf(&mut answer)).await;
            assert_ne!(read.expect("reading the answer"), 0, "it closed");
        }

        let deaf = b"GET /large HTTP/1.1\r\nHost: localhost\r\n\r\n";
        client.write_all(deaf).await.expect("writes a request");
        // Its own kernel holds some 64 KiB at most from here on.
        let socket = SockRef::from(&client);
        socket.set_send_buffer_size(0).expect("a small buffer");
        let mut taken = 0;
        while let Ok(sent) = timeout(Duration::from_millis(500), client.write(&large)).await {
            taken += sent.expect("the connection stays open");
        }
        // What hyper reads ahead is beside it too.
        assert!(taken <= 2 * MOST_UNREAD, "{taken} bytes were taken");
    }

    /// Set on a connection alone, the limit would halve what its client may
    /// send in a round trip.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_connection_has_the_limit_from_its_listener() {
        use std::future::pending;

        use socket2::SockRef;

        use super::MOST_UNREAD;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let socket = SockRef::from(&listener)
            .try_clone()
            .expect("another handle");
        tokio::spawn(serve(listener, Router::new(), LIMITS, pending()));

        let mut client = TcpStream::connect(addr).await.expect("connects");
        let request = b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n";
        client.write_all(request).await.expect("writes a request");
        soon(client.readable()).await.expect("the server answers");

        assert_eq!(socket.recv_buffer_size().expect("its size"), MOST_UNREAD);
    }

    #[tokio::test]
    async fn headers_that_have_not_ended_after_64_kib_are_refused() {
        let (addr, _stop) = start(LIMITS).await;
        let start = "GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Long: ";
        for (end, answer) in [("\r\n\r\n", "HTTP/1.1 200"), ("", "HTTP/1.1 431")] {
            let long = "x".repeat(MOST_GATHERED - start.len() - end.len());
            let request = format!("{start}{long}{end}");
            let mut client = TcpStream::connect(addr).await.expect("connects");
            let written = client.write_all(request.as_bytes()).await;
            written.expect("writes a request");
            let mut response = String::new();
            let read = soon(client.read_to_string(&mut response)).await;
            read.expect("reading the response");
            assert!(response.starts_with(answer), "it is not {answer}");
        }
    }

    /// What counts what the server has yet to send, such as the files
    /// module's places, goes by this.
    #[tokio::test]
    async fn a_piece_of_an_answer_is_kept_until_it_is_written() {
        let piece: Arc<[u8]> = vec![0; LARGE].into();
        let kept = Arc::downgrade(&piece);
        let piece = Arc::new(Mutex::new(Some(piece)));
        let large = get(move || async move {
            let piece = piece.lock().unwrap().take().expect("one request");
            Bytes::from_owner(piece)
        });
        let (addr, _stop) = start_with(Router::new().route("/large", large), LIMITS).await;

        let mut client = ask_and_read_nothing(addr).await;
        client.read_u8().await.expect("the answer has begun");
        assert_eq!(kept.strong_count(), 1);

        let rest = async {
            let mut taken = Vec::with_capacity(1 << 20);
            while kept.strong_count() > 0 {
                taken.clear();
                // All of it may be here a moment before hyper lets go of it.
                let _ = timeout(Duration::from_millis(10), client.read_buf(&mut taken)).await;
            }
        };
        timeout(Duration::from_secs(5), rest)
            .await
            .expect("it is gone once it is written");
    }

    /// All of the answer is with the kernel at once, so the server closes the
    /// connection, and has no write left to time.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_kernel_gives_up_on_a_client_that_takes_nothing_after_the_close() {
        let router = Router::new().route("/", get(|| async { vec![0_u8; 100_000] }));
        let limits = ConnectionLimits {
            write_timeout: Some(Duration::from_millis(500)),
            ..LIMITS
        };
        let (addr, _stop) = start_with(router, limits).await;
        let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
        socket.set_recv_buffer_size(4096).expect("a small buffer");
        let mut deaf = socket.connect(addr).await.expect("connects");
        deaf.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .expect("writes a request");

        tokio::time::sleep(Duration::from_secs(2)).await;

        // It gets what its own kernel had, and never the rest.
        let mut answer = Vec::new();
        let read = timeout(Duration::from_secs(5), deaf.read_to_end(&mut answer)).await;
        let err = read.expect("the connection is gone").expect_err("a reset");
        assert_eq!(err.kind(), std::io::ErrorKind::ConnectionReset);
        assert!(answer.len() < 100_000, "the whole answer came");
    }

    /// As many as are served at once, 128 at least, as `TcpListener::bind`
    /// leaves room for, and 512 at most.
    #[test]
    fn as_many_wait_to_be_accepted_as_are_served_at_once_within_bounds() {
        let waiting = |served| waiting(NonZeroUsize::new(served).expect("positive"));
        assert_eq!(waiting(1), 128);
        assert_eq!(waiting(64), 128);
        assert_eq!(waiting(128), 128);
        assert_eq!(waiting(300), 300);
        assert_eq!(waiting(512), 512);
        assert_eq!(waiting(1024), 512);
        assert_eq!(waiting(usize::MAX), 512);
    }

    /// Where it has no room left, Linux drops a new connection without a word,
    /// and its client tries again a second later. `TcpListener::bind` leaves
    /// room for 128.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_burst_of_connections_waits_for_the_server_to_accept_it() {
        // Linux takes the lower of the two: 4,096 by default since 5.4.
        let most = std::fs::read_to_string("/proc/sys/net/core/somaxconn")
            .ok()
            .and_then(|most| most.trim().parse().ok())
            .unwrap_or(usize::MAX);
        let served = NonZeroUsize::new(1024).expect("positive");
        let listener = listen(SocketAddr::from(([127, 0, 0, 1], 0)), served).expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        // None of them is accepted.
        let mut waiting = Vec::new();
        for made in 0..200.min(most) {
            let connected = timeout(Duration::from_millis(500), TcpStream::connect(addr))
                .await
                .unwrap_or_else(|_| panic!("connection {made} had to try again"));
            waiting.push(connected.expect("connects"));
        }
    }

    #[tokio::test]
    async fn a_port_that_is_taken_is_not_listened_on() {
        let taken = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let addr = taken.local_addr().expect("the bound address");
        let error = listen(addr, ONE).expect_err("the port is taken");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }

    /// The server's side of a connection that it closed lingers on the port
    /// for a minute.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_listens_again_at_once_on_the_port_that_it_has_just_left() {
        let listener = listen(SocketAddr::from(([127, 0, 0, 1], 0)), ONE).expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let mut client = TcpStream::connect(addr).await.expect("connects");
        let (served, _) = listener.accept().await.expect("accepts it");
        // The server closes first, as it does as it stops.
        drop(served);
        let mut rest = Vec::new();
        client
            .read_to_end(&mut rest)
            .await
            .expect("the server closes it");
        drop(client);
        drop(listener);
        listen(addr, ONE).expect("listens there again at once");
    }

    /// A connection that comes before `serve` starts waits with the limit too.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_listener_holds_little_unread_before_it_serves() {
        use socket2::SockRef;

        use super::MOST_UNREAD;

        let listener = listen(SocketAddr::from(([127, 0, 0, 1], 0)), ONE).expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let socket = SockRef::from(&listener);
        assert_eq!(socket.recv_buffer_size().expect("its size"), MOST_UNREAD);
        let _waiting = TcpStream::connect(addr).await.expect("connects");
        let (accepted, _) = listener.accept().await.expect("accepts it");
        let accepted = SockRef::from(&accepted);
        assert_eq!(accepted.recv_buffer_size().expect("its size"), MOST_UNREAD);
    }

    /// Where this machine has IPv6.
    #[tokio::test]
    async fn an_ipv6_address_is_listened_on_too() {
        let loopback = SocketAddr::from((Ipv6Addr::LOCALHOST, 0));
        if std::net::TcpListener::bind(loopback).is_err() {
            return;
        }
        let listener = listen(loopback, ONE).expect("listens");
        let addr = listener.local_addr().expect("the bound address");
        let _client = TcpStream::connect(addr).await.expect("connects");
        let (_, from) = listener.accept().await.expect("accepts it");
        assert!(from.is_ipv6());
    }
}
