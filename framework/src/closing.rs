//! The end of a connection, once the server has nothing more to say on it.

use std::time::Duration;

use socket2::SockRef;
use tokio::{
    net::TcpStream,
    task::coop::consume_budget,
    time::{sleep, timeout},
};

use crate::timed_writes::Left;

/// How long a client that is still sending has, at most, to take the answer
/// that did not wait for that.
const TO_BE_HEARD: Duration = Duration::from_secs(5);

/// About how many bytes a connection may leave with the kernel as it closes:
/// Linux does not say when the client has taken the last of them.
const LITTLE: usize = 3 * 1024;

/// Ends a connection on which hyper has written all that it will.
///
/// The kernel may hold some of that yet, for a client that has not taken it,
/// and goes on offering it once the connection is closed, where nothing counts
/// it: whoever read nothing could leave 192 KiB behind with each connection,
/// and make as many as they liked ([ADR 0152]). So this returns, and the
/// connection's slot is free, only once the client has taken all of it, or the
/// kernel has been told to drop the rest, as it is after [`Left::limit`]. A
/// client that has it all is not waited for, whether it closes its own side or
/// not.
///
/// One that is `still_sending` as its last request is answered may lose the
/// answer to a close: the kernel resets a connection that is closed with
/// something unread, or that still gets something after, and a client that
/// meets this may never look. So what it sends is read and thrown away until
/// it has closed its side too, for [`TO_BE_HEARD`] at most ([ADR 0149]).
///
/// [ADR 0149]: ../../docs/adr/0149-hear-out-a-client-that-is-answered-early.md
/// [ADR 0152]: ../../docs/adr/0152-count-a-connection-until-its-client-has-its-answers.md
pub async fn close(left: Left<TcpStream>, still_sending: bool) {
    let to_be_heard = still_sending.then_some(TO_BE_HEARD);
    close_within(left, to_be_heard).await;
}

async fn close_within(left: Left<TcpStream>, to_be_heard: Option<Duration>) {
    let Left {
        stream,
        written,
        limit,
    } = left;
    let stream = if written > LITTLE {
        writable_once_all_is_taken(stream)
    } else {
        // It cannot hold more, and to ask costs as much as a small request.
        Ok(stream)
    };
    let Ok(stream) = stream else { return };
    let answer = async {
        let taken = stream.writable();
        let taken = match limit {
            Some(limit) => timeout(limit, taken).await.is_ok(),
            None => taken.await.is_ok(),
        };
        if taken {
            // Tells the client that nothing more comes.
            let _ = SockRef::from(&stream).shutdown(std::net::Shutdown::Write);
        } else {
            tracing::debug!("dropping what a client has not taken of its last answers");
            let _ = stream.set_zero_linger();
        }
    };
    let rest_of_the_request = async {
        if let Some(to_be_heard) = to_be_heard {
            tokio::select! {
                // First, since the other never ends for a client that sends
                // fast enough.
                biased;
                () = sleep(to_be_heard) => {}
                () = read_and_throw_away(&stream) => {}
            }
        }
    };
    tokio::join!(answer, rest_of_the_request);
}

/// The same stream, which the kernel calls writable from here on once the
/// client has acknowledged all that was written, but for some 3 KB, and not
/// before: it does so while a third of the send buffer is free, and this makes
/// that as small as it gets, 4,608 bytes. What is in it stays.
#[cfg(target_os = "linux")]
fn writable_once_all_is_taken(stream: TcpStream) -> std::io::Result<TcpStream> {
    SockRef::from(&stream).set_send_buffer_size(0)?;
    // tokio still has it as writable from before, and asks the kernel anew only
    // of a stream that it has not seen.
    TcpStream::from_std(stream.into_std()?)
}

/// Other kernels go by other rules.
#[cfg(not(target_os = "linux"))]
fn writable_once_all_is_taken(stream: TcpStream) -> std::io::Result<TcpStream> {
    Ok(stream)
}

/// Until the client has closed its side.
async fn read_and_throw_away(stream: &TcpStream) {
    while stream.readable().await.is_ok() {
        // While more always waits, nothing else here lets others have their
        // turn, the clock of whoever calls this among them.
        consume_budget().await;
        // Not kept over the wait, which would make it a part of the task of
        // every connection.
        let mut space = [0; 16 * 1024];
        match stream.try_read(&mut space) {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{future::poll_fn, io::ErrorKind, pin::pin, task::Poll};

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpSocket},
        task::coop,
        time::Instant,
    };

    use super::*;

    /// A limit that no test here may reach, and one that ends soon.
    const LONG: Duration = Duration::from_secs(5);
    const SHORT: Duration = Duration::from_millis(300);
    /// More than the client's kernel takes for it, and less than the
    /// server's does.
    const ANSWER: usize = 100_000;

    /// What is left of a connection on which the kernel holds all of an answer
    /// of this many bytes, and its client, which has read nothing.
    async fn answered(bytes: usize) -> (Left<TcpStream>, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let addr = listener.local_addr().expect("the bound address");
        let client = TcpSocket::new_v4().expect("a socket");
        client.set_recv_buffer_size(4096).expect("a small buffer");
        let (client, accepted) = tokio::join!(client.connect(addr), listener.accept());
        let (mut server, _) = accepted.expect("a connection");
        let answer = vec![7; bytes];
        let written = timeout(LONG, server.write_all(&answer)).await;
        written.expect("there is room").expect("it is open");
        let left = Left {
            stream: server,
            written: bytes,
            limit: Some(LONG),
        };
        (left, client.expect("connects"))
    }

    /// As one does that keeps its connections for the next request, and has
    /// not noticed that this one is over.
    #[tokio::test]
    async fn a_client_that_has_all_of_its_answer_is_not_waited_for() {
        for bytes in [1000, ANSWER] {
            let (left, mut client) = answered(bytes).await;
            let mut answer = vec![0; bytes];
            client.read_exact(&mut answer).await.expect("the answer");

            let closed = timeout(LONG / 2, close_within(left, None)).await;

            closed.expect("the client has all that was said");
            let more = client.read(&mut [0; 1]).await;
            assert_eq!(more.expect("it closes as it should"), 0);
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn one_that_takes_its_time_is_waited_for() {
        let (left, mut client) = answered(ANSWER).await;
        let closing = tokio::spawn(close_within(left, None));

        let mut taken = 0;
        while taken < ANSWER / 2 {
            sleep(Duration::from_millis(5)).await;
            assert!(!closing.is_finished(), "gone after {taken} bytes");
            taken += client.read(&mut [0; 4096]).await.expect("the answer");
        }

        let mut rest = Vec::new();
        let read = client.read_to_end(&mut rest).await;
        assert_eq!(read.expect("it closes as it should"), ANSWER - taken);
        closing.await.expect("no panic");
    }

    /// The kernel is told to drop the rest, and the client hears of it.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn one_that_takes_nothing_has_the_limit_and_no_more() {
        let (mut left, mut client) = answered(ANSWER).await;
        left.limit = Some(SHORT);
        let began = Instant::now();

        let closed = timeout(LONG, close_within(left, None)).await;

        closed.expect("the limit is up");
        assert!(began.elapsed() >= SHORT, "{:?}", began.elapsed());
        let mut answer = Vec::new();
        let read = client.read_to_end(&mut answer).await;
        let err = read.expect_err("a reset");
        assert_eq!(err.kind(), ErrorKind::ConnectionReset);
        assert!(answer.len() < ANSWER, "all of it came");
    }

    #[tokio::test]
    async fn one_that_is_still_sending_can_take_its_answer() {
        // Of the larger one, the client has to take some for the rest to come.
        for bytes in [1000, ANSWER] {
            let (left, mut client) = answered(bytes).await;
            let closing = tokio::spawn(close_within(left, Some(LONG)));

            // All that it has to say first, as many clients do.
            let request = vec![7; 20 * 1024 * 1024];
            let sent = timeout(LONG, client.write_all(&request)).await;
            sent.expect("it is read").expect("it is open");
            let mut answer = Vec::new();
            let read = client.read_to_end(&mut answer).await;
            assert_eq!(read.expect("no reset"), bytes);

            assert!(!closing.is_finished(), "it does not wait for the client");
            drop(client);
            let closed = timeout(LONG / 2, closing).await;
            closed.expect("the client has gone").expect("no panic");
        }
    }

    /// Whoever sends faster than it is read would keep the thread for as long as
    /// they like otherwise, and the limit on their time would not be looked at.
    #[tokio::test]
    async fn to_read_what_still_comes_lets_others_have_their_turn() {
        let (left, mut client) = answered(1000).await;
        let sent = client.write_all(&[7; 1000]).await;
        sent.expect("there is room");
        left.stream.readable().await.expect("it is here");

        poll_fn(|cx| {
            while let Poll::Ready(turn) = coop::poll_proceed(cx) {
                turn.made_progress();
            }
            let reading = pin!(read_and_throw_away(&left.stream));
            assert!(reading.poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;

        let unread = left.stream.try_read(&mut [0; 2000]);
        assert_eq!(unread.expect("nothing was read out of turn"), 1000);
    }

    /// Every connection's task has room for this from its start.
    #[tokio::test]
    async fn it_takes_little_room() {
        let (left, _client) = answered(1000).await;

        let room = size_of_val(&close_within(left, Some(LONG)));

        assert!(room < 1024, "{room} bytes");
    }

    #[tokio::test]
    async fn one_that_does_not_stop_sending_is_given_so_long() {
        for sends in [false, true] {
            let (left, mut client) = answered(1000).await;
            let began = Instant::now();
            let closing = close_within(left, Some(SHORT));

            let request = vec![7; 1024 * 1024];
            let send = async { while sends && client.write_all(&request).await.is_ok() {} };
            let (closed, ()) = tokio::join!(timeout(LONG, closing), send);

            closed.expect("its time is up");
            assert!(began.elapsed() >= SHORT, "{:?}", began.elapsed());
        }
    }
}
