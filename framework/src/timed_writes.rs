//! A connection that ends once its client takes nothing of its answers.

use std::{
    io::{self, IoSlice},
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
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
/// [ADR 0147]: ../../docs/adr/0147-close-a-connection-whose-client-takes-nothing.md
#[derive(Debug)]
pub struct TimedWrites<S> {
    stream: S,
    /// `None` lets a write wait for ever.
    limit: Option<Duration>,
    /// What to do with the stream before the write fails.
    on_timeout: fn(&S),
    /// Runs while a write waits.
    waiting: Option<Pin<Box<Sleep>>>,
}

impl<S> TimedWrites<S> {
    pub fn new(stream: S, limit: Option<Duration>, on_timeout: fn(&S)) -> Self {
        Self {
            stream,
            limit,
            on_timeout,
            waiting: None,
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
        (self.on_timeout)(&self.stream);
        Poll::Ready(Err(io::ErrorKind::TimedOut.into()))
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

impl<S: AsyncWrite + Unpin> AsyncWrite for TimedWrites<S> {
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

    /// A TCP stream's flush never waits, and nor does its shutdown.
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex},
        time::{Instant, timeout},
    };

    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);

    /// A connection that holds 16 bytes that its client has not taken.
    fn connection(limit: Option<Duration>) -> (TimedWrites<DuplexStream>, DuplexStream) {
        let (server, client) = duplex(16);
        (TimedWrites::new(server, limit, |_| ()), client)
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
}
