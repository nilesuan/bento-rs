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

/// The most that one write gives the kernel.
const PIECE: usize = 128 * 1024;

/// Waits until a stream has room for a piece more.
type Room<S> = fn(&S, &mut Context<'_>) -> Poll<io::Result<()>>;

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
    /// Asked before each write, which is a piece at most.
    room: Room<S>,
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
        Self::new(
            stream,
            limit,
            kernel::poll_room,
            kernel::give_up_on_the_rest,
        )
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
        room: Room<S>,
        leave: fn(&S, Option<Duration>),
    ) -> (Self, oneshot::Receiver<Left<S>>) {
        let (left, once_dropped) = oneshot::channel();
        let connection = Self {
            stream: Some(stream),
            limit,
            waiting: None,
            time_is_up: false,
            written: 0,
            room,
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

impl<S: AsyncWrite + Unpin> TimedWrites<S> {
    /// Writes the first piece of `contents`, once there is room for it.
    fn poll_write_piece(
        &mut self,
        cx: &mut Context<'_>,
        contents: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let room = self.room;
        let mut stream = self.stream();
        ready!(room(&stream, cx))?;
        let mut length = 0;
        let fit = contents.iter().take_while(|content| {
            length += content.len();
            length <= PIECE
        });
        let (fit, others) = contents.split_at(fit.count());
        if fit.iter().all(|content| content.is_empty())
            && let Some(first) = others.first()
            && let Some((piece, _)) = first.split_at_checked(PIECE)
        {
            return stream.as_mut().poll_write(cx, piece);
        }
        stream.as_mut().poll_write_vectored(cx, fit)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TimedWrites<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        content: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll_write_vectored(cx, &[IoSlice::new(content)])
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        contents: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let written = this.poll_write_piece(cx, contents);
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
    use std::{
        io,
        task::{Context, Poll, ready},
        time::Duration,
    };

    use rustix::{
        event::{PollFd, PollFlags, Timespec, poll},
        io::retry_on_intr,
    };
    use socket2::SockRef;
    use tokio::{io::Interest, net::TcpStream};

    use super::PIECE;

    /// About the most bytes of an answer that the kernel takes ahead of what it
    /// sends. Linux takes up to 4 MiB otherwise, for each client that does not
    /// read, and has room again only once a third of that has gone: at 20 KB/s,
    /// a client that reads all the time would look for a minute as if it took
    /// nothing. With this, it has room again once less than half of this
    /// waits, so a client that takes 192 KiB of [`MOST_HELD`] within the limit
    /// is seen to take something.
    pub const MOST_UNSENT: u32 = 128 * 1024;

    /// The most that the kernel holds of a client's answers, with what it has
    /// sent and the client has not acknowledged ([ADR 0152]). Linux makes room
    /// for more as a client takes more, up to 4 MiB, and one that stopped then
    /// would leave as much. So one connection carries no more than this in a
    /// round trip, which is plenty for a proxy next to the server.
    ///
    /// [ADR 0152]: ../../docs/adr/0152-count-a-connection-until-its-client-has-its-answers.md
    pub const MOST_HELD: usize = 256 * 1024;

    /// Linux has room for more while a third of this is free, so that a piece
    /// more makes [`MOST_HELD`].
    const SEND_BUFFER: usize = (MOST_HELD - PIECE) / 2 * 3;

    pub fn hold_little(stream: &TcpStream) {
        let stream = SockRef::from(stream);
        log_failure(stream.set_tcp_notsent_lowat(MOST_UNSENT));
        // Linux doubles it, for what it keeps beside the bytes themselves.
        log_failure(stream.set_send_buffer_size(SEND_BUFFER / 2));
    }

    /// Has [`poll_room`] wait until the client has taken all but the last 3 KB
    /// or so. This makes the send buffer as small as it gets, 4,608 bytes, and
    /// what is in it stays.
    pub fn hold_no_more(stream: &TcpStream) {
        log_failure(SockRef::from(stream).set_send_buffer_size(0));
    }

    /// Waits until the kernel says that it has room for more. It does not go
    /// by that itself as it takes a write: it fills up a packet of which it has
    /// sent a part, however much it holds. Without this, a client that took a
    /// lot and then stopped left up to 1.7 MB behind this buffer.
    pub fn poll_room(stream: &TcpStream, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        poll_until_it_has_room(stream, cx, || {
            let mut asked = [PollFd::new(stream, PollFlags::OUT)];
            match retry_on_intr(|| poll(&mut asked, Some(&Timespec::default())))? {
                0 => Err(io::ErrorKind::WouldBlock.into()),
                _ => Ok(()),
            }
        })
    }

    /// The kernel tells tokio once it has room, since it was asked. But tokio
    /// takes any other news of the stream, such as that its client has sent
    /// something, for that too, if it comes while the kernel is asked. So only
    /// the kernel's own answer counts.
    pub(super) fn poll_until_it_has_room(
        stream: &TcpStream,
        cx: &mut Context<'_>,
        mut ask: impl FnMut() -> io::Result<()>,
    ) -> Poll<io::Result<()>> {
        loop {
            match stream.try_io(Interest::WRITABLE, &mut ask) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    ready!(stream.poll_write_ready(cx))?;
                }
                answer => return Poll::Ready(answer),
            }
        }
    }

    /// The kernel may hold the last 3 KB or so once the server has closed a
    /// connection, and more once the process has ended. It would go on offering
    /// that for minutes, beside the connections that count. Not for an open
    /// connection: this clock does not start again each time that a client
    /// takes a little, so it would end some that read slowly but all the time.
    pub fn give_up_on_the_rest(stream: &TcpStream, limit: Option<Duration>) {
        log_failure(SockRef::from(stream).set_tcp_user_timeout(limit));
    }

    fn log_failure(set: io::Result<()>) {
        if let Err(error) = set {
            tracing::debug!(%error, "limiting what the kernel holds for a connection failed");
        }
    }
}

/// Only Linux has the options, and the rule by which it has room.
#[cfg(not(target_os = "linux"))]
pub mod kernel {
    use std::{
        io,
        task::{Context, Poll},
        time::Duration,
    };

    use tokio::net::TcpStream;

    pub fn hold_little(_: &TcpStream) {}

    pub fn hold_no_more(_: &TcpStream) {}

    pub fn poll_room(stream: &TcpStream, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        stream.poll_write_ready(cx)
    }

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
        let room = |_: &DuplexStream, _: &mut Context<'_>| Poll::Ready(Ok(()));
        (TimedWrites::new(server, limit, room, |_, _| {}), client)
    }

    /// A stream that takes whatever it is given, whether it has room or not.
    #[derive(Default)]
    struct Greedy {
        has_room: bool,
        taken: Vec<usize>,
    }

    impl AsyncWrite for Greedy {
        fn poll_write(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            content: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.get_mut().taken.push(content.len());
            Poll::Ready(Ok(content.len()))
        }

        fn poll_write_vectored(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
            contents: &[IoSlice<'_>],
        ) -> Poll<io::Result<usize>> {
            let length = contents.iter().map(|content| content.len()).sum();
            self.get_mut().taken.push(length);
            Poll::Ready(Ok(length))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    fn greedy(has_room: bool) -> (TimedWrites<Greedy>, oneshot::Receiver<Left<Greedy>>) {
        let stream = Greedy {
            has_room,
            ..Greedy::default()
        };
        let room = |stream: &Greedy, _: &mut Context<'_>| match stream.has_room {
            true => Poll::Ready(Ok(())),
            false => Poll::Pending,
        };
        TimedWrites::new(stream, Some(LIMIT), room, |_, _| {})
    }

    /// Linux takes more than it has room for.
    #[tokio::test(start_paused = true)]
    async fn nothing_is_written_until_there_is_room_and_that_is_timed_too() {
        let (mut connection, left) = greedy(false);
        let started = Instant::now();

        let written = timeout(LIMIT * 10, connection.write(&[7; 17])).await;

        let err = written.expect("the write ends").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert_eq!(started.elapsed(), LIMIT);
        drop(connection);
        assert!(left.await.expect("the stream").stream.taken.is_empty());
    }

    /// The first of these that fit in one, or a part of one that does not.
    #[tokio::test]
    async fn a_write_is_a_piece_at_most() {
        const HALF: usize = PIECE / 2;
        for (offered, taken) in [
            (vec![100, HALF], 100 + HALF),
            (vec![100, HALF, HALF, 100], 100 + HALF),
            (vec![HALF, HALF, 1], PIECE),
            (vec![PIECE], PIECE),
            (vec![PIECE + 1, 100], PIECE),
            (vec![0, PIECE + 1], PIECE),
        ] {
            let (mut connection, _left) = greedy(true);
            let contents: Vec<Vec<u8>> = offered.iter().map(|&length| vec![7; length]).collect();
            let contents: Vec<_> = contents
                .iter()
                .map(|content| IoSlice::new(content))
                .collect();

            let written = connection.write_vectored(&contents).await;

            assert_eq!(written.expect("there is room"), taken, "of {offered:?}");
        }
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
        let written = timeout(LIMIT * 10, server.write_all(&[7; 17])).await;
        written.expect("the write ends").expect_err("it waits");

        drop(server);

        let left = left.await.expect("the stream");
        assert_eq!(left.limit, Some(Duration::ZERO));
    }

    /// A connection that the server has accepted, and its client.
    #[cfg(target_os = "linux")]
    async fn accepted() -> (TimedWrites<TcpStream>, TcpStream) {
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let (client, accepted) = tokio::join!(TcpStream::connect(addr), listener.accept());
        let (stream, _) = accepted.expect("a connection");
        let (connection, _left) = TimedWrites::accepted(stream, Some(LIMIT));
        (connection, client.expect("connects"))
    }

    /// It takes more than it has room for.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_write_waits_for_room_though_the_kernel_would_take_it() {
        const A_MOMENT: Duration = Duration::from_millis(100);
        let (mut connection, _client) = accepted().await;

        while let Ok(written) = timeout(A_MOMENT, connection.write(&[7; 16 * 1024])).await {
            written.expect("the client is there");
        }

        let stream = connection.stream.as_ref().expect("it is open");
        let taken = socket2::SockRef::from(stream).send(b"more");
        assert_eq!(taken.expect("the kernel takes it"), 4);
    }

    /// tokio takes what its client sends meanwhile for an answer.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn only_the_kernel_says_that_there_is_room() {
        use tokio::io::Interest;

        let (connection, client) = accepted().await;
        let stream = connection.stream.as_ref().expect("it is open");
        stream.writable().await.expect("it is open");
        // tokio takes a new stream for readable, until a read finds nothing.
        while stream.try_io(Interest::READABLE, || Ok(())).is_ok() {
            stream.try_read(&mut [0]).expect_err("nothing was sent");
        }
        let began = Instant::now();
        let mut asked = 0;

        let room = std::future::poll_fn(|cx| {
            Poll::Ready(kernel::poll_until_it_has_room(stream, cx, || {
                asked += 1;
                if asked == 1 {
                    client.try_write(b"more").expect("there is room");
                    while stream.try_io(Interest::READABLE, || Ok(())).is_err() {
                        assert!(began.elapsed() < LIMIT, "nothing came");
                        std::thread::yield_now();
                    }
                }
                Err(io::ErrorKind::WouldBlock.into())
            }))
        });

        assert!(room.await.is_pending(), "it has none");
        assert_eq!(asked, 2);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_kernel_makes_no_more_room_for_a_client_that_takes_a_lot() {
        const A_LOT: usize = 8 * 1024 * 1024;
        let (mut connection, mut client) = accepted().await;

        let mut taken = vec![0; A_LOT];
        let (sent, taken) = tokio::join!(
            connection.write_all(&[7; A_LOT]),
            client.read_exact(&mut taken)
        );
        sent.and(taken).expect("the client takes it");

        let stream = connection.stream.as_ref().expect("the stream");
        let room = socket2::SockRef::from(stream).send_buffer_size();
        let room = room.expect("the option");
        assert!(room <= kernel::MOST_HELD, "room for {room} bytes");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_kernel_has_a_limit_of_its_own_only_once_the_connection_ends() {
        use socket2::SockRef;

        let (connection, _client) = accepted().await;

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
