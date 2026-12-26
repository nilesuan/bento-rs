//! A connection that ends once its client takes nothing of its answers, and
//! not before a client that is still sending could take the last one.

use std::{
    io::{self, IoSlice},
    mem::MaybeUninit,
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    time::{Instant, Sleep, sleep},
};

use crate::unread::Unread;

/// How long a client that is still sending has, at most, to take the answer
/// that did not wait for that.
const TO_BE_HEARD: Duration = Duration::from_secs(5);

/// One that sends nothing for this long is done, but leaves its side open.
const SILENCE: Duration = Duration::from_secs(1);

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
/// Its shutdown waits for a client whose last request was answered `unread`
/// ([ADR 0149]).
///
/// [ADR 0147]: ../../docs/adr/0147-close-a-connection-whose-client-takes-nothing.md
/// [ADR 0149]: ../../docs/adr/0149-hear-out-a-client-that-is-answered-early.md
#[derive(Debug)]
pub struct TimedWrites<S> {
    stream: S,
    /// `None` lets a write wait for ever.
    limit: Option<Duration>,
    /// Runs while a write waits.
    waiting: Option<Pin<Box<Sleep>>>,
    unread: Unread,
    /// Runs while the shutdown waits, which it does until then at most.
    closing: Option<(Pin<Box<Sleep>>, Instant)>,
    /// Called as the connection ends, for what the kernel still holds of it.
    leave: fn(&S, Option<Duration>),
}

impl TimedWrites<TcpStream> {
    /// A connection that the server has accepted.
    pub fn accepted(stream: TcpStream, limit: Option<Duration>, unread: Unread) -> Self {
        kernel::hold_little(&stream);
        Self::new(stream, limit, unread, kernel::give_up_on_the_rest)
    }
}

impl<S> TimedWrites<S> {
    fn new(
        stream: S,
        limit: Option<Duration>,
        unread: Unread,
        leave: fn(&S, Option<Duration>),
    ) -> Self {
        Self {
            stream,
            limit,
            waiting: None,
            unread,
            closing: None,
            leave,
        }
    }

    /// What became of a write: an error, if it waits and the limit is up.
    fn timed<T>(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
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
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
    }
}

impl<S> Drop for TimedWrites<S> {
    fn drop(&mut self) {
        (self.leave)(&self.stream, self.limit);
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TimedWrites<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_read(cx, buffer)
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for TimedWrites<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        content: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = Pin::new(&mut this.stream).poll_write(cx, content);
        this.timed(cx, written)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        contents: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = Pin::new(&mut this.stream).poll_write_vectored(cx, contents);
        this.timed(cx, written)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    /// A TCP stream's flush never waits, and nor does its own shutdown.
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    /// Tells the client that nothing more comes. If it may still be sending a
    /// request that has its answer, what it sends is then read and thrown
    /// away until it has closed its side too, or falls silent, for
    /// [`TO_BE_HEARD`] at most: the kernel resets a connection that is closed
    /// with something unread, or that still gets something after, and a
    /// client that is told so before it has read the answer may never read
    /// it.
    ///
    /// hyper reads the rest of a small body by itself, which nothing here
    /// can tell from one that is still to come: [`SILENCE`] ends the wait.
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let (wait, end) = match &mut this.closing {
            Some(closing) => closing,
            closing @ None => {
                ready!(Pin::new(&mut this.stream).poll_shutdown(cx))?;
                if !this.unread.is_so() {
                    return Poll::Ready(Ok(()));
                }
                closing.insert((Box::pin(sleep(SILENCE)), Instant::now() + TO_BE_HEARD))
            }
        };
        // Before the rest, which never ends for one that sends fast enough.
        if wait.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(()));
        }
        let mut space = [MaybeUninit::uninit(); 16 * 1024];
        loop {
            let mut sent = ReadBuf::uninit(&mut space);
            let read = ready!(Pin::new(&mut this.stream).poll_read(cx, &mut sent));
            if read.is_err() || sent.filled().is_empty() {
                return Poll::Ready(Ok(()));
            }
            wait.as_mut().reset((Instant::now() + SILENCE).min(*end));
        }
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
    use axum::body::Bytes;
    use http_body_util::Full;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
        time::{advance, timeout},
    };

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    /// A connection that holds 16 bytes that its client has not taken.
    fn connection(limit: Option<Duration>) -> (TimedWrites<DuplexStream>, DuplexStream) {
        let (server, client) = duplex(16);
        let server = TimedWrites::new(server, limit, Unread::default(), |_, _| {});
        (server, client)
    }

    /// The same, for a client whose request was answered unread.
    fn answered_early() -> (TimedWrites<DuplexStream>, DuplexStream) {
        let (server, client) = connection(None);
        drop(server.unread.watch(Full::<Bytes>::from("not read")));
        (server, client)
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_fails_once_its_client_has_taken_nothing_for_the_limit() {
        let (mut server, _client) = connection(Some(LIMIT));
        let started = Instant::now();

        let written = timeout(LIMIT * 10, server.write_all(&[7; 17])).await;

        let err = written.expect("the write ends").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed(), LIMIT);
    }

    /// hyper copies an answer into one buffer first where they do not.
    #[test]
    fn writes_of_several_buffers_reach_the_connection_as_they_are() {
        let (server, _client) = connection(Some(LIMIT));

        assert!(server.is_write_vectored());
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_keeps_taking_a_little_gets_all_of_it() {
        let (mut server, mut client) = connection(Some(LIMIT));
        let started = Instant::now();
        let sent: Vec<u8> = (0..=255).collect();

        let send = async {
            server.write_all(&sent).await.expect("the client takes it");
            drop(server);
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
        let (mut server, mut client) = connection(Some(LIMIT));

        for _ in 0..3 {
            server.write_all(&[7; 16]).await.expect("there is room");
            sleep(LIMIT * 10).await;
            client.read_exact(&mut [0; 16]).await.expect("16 bytes");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_limit_a_write_waits_for_as_long_as_its_client_does() {
        let (mut server, _client) = connection(None);

        let written = timeout(LIMIT * 1_000, server.write_all(&[7; 17])).await;

        assert!(written.is_err(), "the write did not wait");
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_is_still_sending_can_take_its_answer() {
        let (mut server, mut client) = answered_early();
        let started = Instant::now();

        let answer = async {
            server.write_all(b"no").await.expect("there is room");
            server.shutdown().await.expect("the client is there");
            drop(server);
        };
        let ask = async {
            // All that it has to say first, as many clients do.
            let sent = client.write_all(&[7; 100_000]).await;
            sent.expect("the server takes it");
            let mut answer = String::new();
            client
                .read_to_string(&mut answer)
                .await
                .expect("the answer");
            drop(client);
            answer
        };
        let ((), answer) = tokio::join!(answer, ask);

        assert_eq!(answer, "no");
        assert_eq!(started.elapsed(), Duration::ZERO, "the client has closed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_does_not_close_is_given_5_seconds_or_one_of_silence() {
        for (pieces, given) in [(0, 1_000), (1, 1_900), (4, 4_600), (5, 5_000), (9, 5_000)] {
            let (mut server, mut client) = answered_early();
            let started = Instant::now();

            let send = async {
                for _ in 0..pieces {
                    sleep(Duration::from_millis(900)).await;
                    let sent = client.write_all(&[7; 16]).await;
                    sent.expect("the server takes it");
                }
                sleep(LIMIT).await;
            };
            tokio::select! {
                closed = server.shutdown() => closed.expect("it closes"),
                () = send => panic!("it takes more than a minute"),
            }

            assert_eq!(started.elapsed(), Duration::from_millis(given), "{pieces}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn nor_is_one_given_more_that_sends_faster_than_it_is_read() {
        let client = tokio::io::join(tokio::io::repeat(7), tokio::io::sink());
        let mut server = TimedWrites::new(client, None, Unread::default(), |_, _| {});
        drop(server.unread.watch(Full::<Bytes>::from("not read")));

        let clock = async {
            for _ in 0..60 {
                advance(Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            closed = server.shutdown() => closed.expect("it closes"),
            () = clock => panic!("it takes more than a minute"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_whose_request_was_read_closes_at_once() {
        let (mut server, _client) = connection(None);
        let started = Instant::now();

        server.shutdown().await.expect("it closes");

        assert_eq!(started.elapsed(), Duration::ZERO);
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

        let connection = TimedWrites::accepted(stream, Some(LIMIT), Unread::default());

        let socket = SockRef::from(&connection.stream);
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
