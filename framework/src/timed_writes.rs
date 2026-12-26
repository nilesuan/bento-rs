//! A connection that ends once its client takes nothing of its answers.

use std::{
    io::{self, IoSlice},
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    sync::oneshot,
    time::{Sleep, sleep},
};

/// A stream whose writes fail once they have waited for `limit` without its
/// client taking anything ([ADR 0147]).
///
/// hyper writes an answer as fast as the client takes it, and waits for as
/// long as the client does not. A client that asks for more than the kernel
/// buffers, and reads none of it, would keep its connection, and what its
/// answer holds, for ever. Only a write that waits is timed: a server that
/// has nothing to write yet is not the client's fault, and one that the
/// client takes something of starts the time again.
///
/// hyper drops this once it is done with the connection, however that came
/// about, and the stream is then left to whoever is to close it.
///
/// [ADR 0147]: ../../docs/adr/0147-close-a-connection-whose-client-takes-nothing.md
#[derive(Debug)]
pub struct TimedWrites<S> {
    /// `None` only once this is dropped.
    stream: Option<S>,
    /// `None` lets a write wait for ever.
    limit: Option<Duration>,
    /// Runs while a write waits.
    waiting: Option<Pin<Box<Sleep>>>,
    /// Whether one waited for the limit.
    time_is_up: bool,
    /// How many bytes were written, in all.
    written: usize,
    /// Called as the connection ends, for what the kernel still holds of it.
    leave: fn(&S, Option<Duration>),
    /// Gets the stream then.
    left: Option<oneshot::Sender<Left<S>>>,
}

/// The stream of a connection that hyper is done with.
#[derive(Debug)]
pub struct Left<S> {
    pub stream: S,
    /// How many bytes were written to it, in all.
    pub written: usize,
    /// How long the client has to take what the kernel still holds of its
    /// answers: no time at all, if it took nothing for the limit already.
    /// `None` is for ever.
    pub limit: Option<Duration>,
}

impl TimedWrites<TcpStream> {
    /// A connection that the server has accepted, and what is left of it once
    /// that is dropped.
    pub fn accepted(
        stream: TcpStream,
        limit: Option<Duration>,
    ) -> (Self, oneshot::Receiver<Left<TcpStream>>) {
        kernel::hold_little(&stream);
        Self::new(stream, limit, kernel::give_up_on_the_rest)
    }
}

impl<S> TimedWrites<S> {
    fn stream(&mut self) -> Pin<&mut S>
    where
        S: Unpin,
    {
        Pin::new(self.stream.as_mut().expect("only the drop takes it"))
    }

    fn new(
        stream: S,
        limit: Option<Duration>,
        leave: fn(&S, Option<Duration>),
    ) -> (Self, oneshot::Receiver<Left<S>>) {
        let (left, once_dropped) = oneshot::channel();
        let connection = Self {
            stream: Some(stream),
            limit,
            waiting: None,
            time_is_up: false,
            written: 0,
            leave,
            left: Some(left),
        };
        (connection, once_dropped)
    }

    /// What became of a write: an error, if it waits and the limit is up.
    fn timed(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        if let Poll::Ready(Ok(count)) = written {
            self.written = self.written.saturating_add(count);
        }
        let Some(limit) = self.limit else {
            return written;
        };
        if written.is_ready() {
            self.waiting = None;
            return written;
        }
        let waiting = self.waiting.get_or_insert_with(|| Box::pin(sleep(limit)));
        ready!(waiting.as_mut().poll(cx));
        tracing::debug!("closing a connection whose client takes nothing of its answer");
        self.time_is_up = true;
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<S> Drop for TimedWrites<S> {
    fn drop(&mut self) {
        let (Some(stream), Some(left)) = (self.stream.take(), self.left.take()) else {
            return;
        };
        (self.leave)(&stream, self.limit);
        let limit = if self.time_is_up {
            Some(Duration::ZERO)
        } else {
            self.limit
        };
        // Nobody waits for it any more where the process ends.
        let _ = left.send(Left {
            stream,
            written: self.written,
            limit,
        });
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TimedWrites<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.get_mut().stream().poll_read(cx, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TimedWrites<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        content: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = this.stream().poll_write(cx, content);
        this.timed(cx, written)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        contents: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = this.stream().poll_write_vectored(cx, contents);
        this.timed(cx, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.as_ref().is_some_and(S::is_write_vectored)
    }

    /// A TCP stream's flush never waits.
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().stream().poll_flush(cx)
    }

    /// The last that hyper does before it drops this, unless the connection
    /// ends in an error. How to close it is for whoever gets the stream.
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// What the kernel holds of an answer for a client that does not take it.
#[cfg(target_os = "linux")]
pub mod kernel {
    use std::{io, time::Duration};

    use socket2::SockRef;
    use tokio::net::TcpStream;

    /// About the most bytes of an answer that the kernel takes ahead of what it
    /// sends. Linux takes up to 4 MiB otherwise, for each client that does not
    /// read, and has room again only once a third of that has gone: at 20 KB/s,
    /// a client that reads all the time would look for a minute as if it took
    /// nothing. With this, it has room again once half of it has gone, so a
    /// client that takes 200 KB within the limit is seen to take something.
    pub const MOST_UNSENT: u32 = 128 * 1024;

    pub fn hold_little(stream: &TcpStream) {
        log_failure(SockRef::from(stream).set_tcp_notsent_lowat(MOST_UNSENT));
    }

    /// The server closes a connection once the kernel has the last of its
    /// answers, and the kernel would go on offering that for minutes, beside
    /// the connections that count. Not for an open connection: this clock does
    /// not start again each time that a client takes a little, so it would end
    /// some that read slowly but all the time.
    pub fn give_up_on_the_rest(stream: &TcpStream, limit: Option<Duration>) {
        log_failure(SockRef::from(stream).set_tcp_user_timeout(limit));
    }

    fn log_failure(set: io::Result<()>) {
        if let Err(error) = set {
            tracing::debug!(%error, "limiting what the kernel holds for a connection failed");
        }
    }
}

/// Only Linux has the options.
#[cfg(not(target_os = "linux"))]
mod kernel {
    use std::time::Duration;

    use tokio::net::TcpStream;

    pub fn hold_little(_: &TcpStream) {}

    pub fn give_up_on_the_rest(_: &TcpStream, _: Option<Duration>) {}
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
        time::{Instant, timeout},
    };

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    type Server = (
        TimedWrites<DuplexStream>,
        oneshot::Receiver<Left<DuplexStream>>,
    );

    /// A connection that holds 16 bytes that its client has not taken.
    fn connection(limit: Option<Duration>) -> (Server, DuplexStream) {
        let (server, client) = duplex(16);
        (TimedWrites::new(server, limit, |_, _| {}), client)
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_fails_once_its_client_has_taken_nothing_for_the_limit() {
        let ((mut server, _left), _client) = connection(Some(LIMIT));
        let started = Instant::now();

        let written = timeout(LIMIT * 10, server.write_all(&[7; 17])).await;

        let err = written.expect("the write ends").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed(), LIMIT);
    }

    /// hyper copies an answer into one buffer first where they do not.
    #[test]
    fn writes_of_several_buffers_reach_the_connection_as_they_are() {
        let ((server, _left), _client) = connection(Some(LIMIT));

        assert!(server.is_write_vectored());
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_keeps_taking_a_little_gets_all_of_it() {
        let ((mut server, left), mut client) = connection(Some(LIMIT));
        let started = Instant::now();
        let sent: Vec<u8> = (0..=255).collect();

        let send = async {
            server.write_all(&sent).await.expect("the client takes it");
            drop((server, left));
        };
        let take = async {
            let mut taken = Vec::new();
            loop {
                sleep(LIMIT - Duration::from_secs(1)).await;
                let mut little = [0; 16];
                match client.read(&mut little).await.expect("the server sends") {
                    0 => break taken,
                    read => taken.extend_from_slice(&little[..read]),
                }
            }
        };
        let ((), taken) = tokio::join!(send, take);

        assert_eq!(taken, sent);
        assert!(started.elapsed() > LIMIT * 10, "{:?}", started.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_with_nothing_to_write_takes_its_time() {
        let ((mut server, _left), mut client) = connection(Some(LIMIT));

        for _ in 0..3 {
            server.write_all(&[7; 16]).await.expect("there is room");
            sleep(LIMIT * 10).await;
            client.read_exact(&mut [0; 16]).await.expect("16 bytes");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_limit_a_write_waits_for_as_long_as_its_client_does() {
        let ((mut server, _left), _client) = connection(None);

        let written = timeout(LIMIT * 1_000, server.write_all(&[7; 17])).await;

        assert!(written.is_err(), "the write did not wait");
    }

    /// Whether hyper has shut the connection down or not.
    #[tokio::test(start_paused = true)]
    async fn the_stream_is_left_once_hyper_is_done_with_it() {
        for shuts_down in [false, true] {
            let ((mut server, left), mut client) = connection(Some(LIMIT));
            for part in ["an ", "answer"] {
                let written = server.write_all(part.as_bytes()).await;
                written.expect("there is room");
            }
            if shuts_down {
                server.shutdown().await.expect("it does nothing");
            }

            drop(server);

            let mut left = left.await.expect("the stream");
            assert_eq!(left.written, "an answer".len());
            assert_eq!(left.limit, Some(LIMIT));
            left.stream.write_all(b"!").await.expect("it is open");
            drop(left);
            let mut answer = String::new();
            let read = client.read_to_string(&mut answer).await;
            read.expect("reading the answer");
            assert_eq!(answer, "an answer!");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_took_nothing_for_the_limit_has_no_more_time() {
        let ((mut server, left), _client) = connection(Some(LIMIT));
        server.write_all(&[7; 17]).await.expect_err("it waits");

        drop(server);

        let left = left.await.expect("the stream");
        assert_eq!(left.limit, Some(Duration::ZERO));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_kernel_has_a_limit_of_its_own_only_once_the_connection_ends() {
        use socket2::SockRef;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let (_client, accepted) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let (stream, _) = accepted.expect("a connection");

        let (connection, _left) = TimedWrites::accepted(stream, Some(LIMIT));

        let socket = SockRef::from(connection.stream.as_ref().expect("the stream"));
        let handle = socket.try_clone().expect("a second handle");
        assert_eq!(
            socket.tcp_notsent_lowat().expect("the option"),
            kernel::MOST_UNSENT
        );
        assert_eq!(handle.tcp_user_timeout().expect("the option"), None);

        drop(connection);

        assert_eq!(handle.tcp_user_timeout().expect("the option"), Some(LIMIT));
    }
}
