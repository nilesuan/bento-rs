//! Reads the rest of a request whose answer did not wait for all of it.

use std::{
    future::poll_fn,
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};

use http_body::{Body, Frame, SizeHint};
use tokio::{runtime::Handle, task::coop::consume_budget, time::timeout};
use tokio_util::task::TaskTracker;

/// How long the rest of a request is read, at most, once its answer has begun.
const TO_BE_HEARD: Duration = Duration::from_secs(5);

/// A request's body, the rest of which is read and thrown away behind the
/// answer where it is dropped before its end ([ADR 0149]).
///
/// hyper would close the connection there. The kernel resets one that is
/// closed with something unread, or that still gets something after, and a
/// client that is still sending may meet that before it has read its answer.
///
/// [ADR 0149]: ../../docs/adr/0149-hear-out-a-client-that-is-answered-early.md
#[derive(Debug)]
pub struct HeardOut<B: Body + Send + Unpin + 'static> {
    /// `None` once it has ended.
    body: Option<B>,
    /// Whether the client sends it unasked, or has been asked for it.
    asked: bool,
    /// Holds the request until its answer begins, or nobody waits for one.
    answering: TaskTracker,
    runtime: Handle,
}

impl<B: Body + Send + Unpin + 'static> HeardOut<B> {
    /// The body of a request that `answering` tracks, on the runtime that
    /// serves it.
    pub fn new(body: B, asked: bool, answering: TaskTracker) -> Self {
        Self {
            body: Some(body),
            asked,
            answering,
            runtime: Handle::current(),
        }
    }
}

impl<B: Body + Send + Unpin + 'static> Body for HeardOut<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        this.asked = true;
        let Some(body) = &mut this.body else {
            return Poll::Ready(None);
        };
        let frame = ready!(Pin::new(body).poll_frame(cx));
        if !matches!(&frame, Some(Ok(frame)) if !frame.is_trailers()) {
            this.body = None;
        }
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.body.as_ref().is_none_or(Body::is_end_stream)
    }

    fn size_hint(&self) -> SizeHint {
        let body = self.body.as_ref();
        body.map_or_else(|| SizeHint::with_exact(0), Body::size_hint)
    }
}

impl<B: Body + Send + Unpin + 'static> Drop for HeardOut<B> {
    fn drop(&mut self) {
        if let Some(body) = self.body.take()
            && self.asked
            && !body.is_end_stream()
        {
            let rest = throw_away(body, self.answering.clone());
            self.runtime.spawn(rest);
        }
    }
}

async fn throw_away<B: Body + Unpin>(mut body: B, answering: TaskTracker) {
    answering.wait().await;
    let mut takes_more = async || {
        let frame = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        matches!(frame, Some(Ok(_)))
    };
    let rest = async {
        while takes_more().await {
            // Such a body may never have to wait for its client.
            consume_budget().await;
        }
    };
    let _ = timeout(TO_BE_HEARD, rest).await;
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::{body::Bytes, http::HeaderMap};
    use http_body_util::{BodyExt as _, Channel, Full, channel::Sender};
    use tokio::{
        sync::oneshot,
        time::{Instant, advance, sleep},
    };

    use super::*;

    /// A request whose answer has begun, and its client.
    fn answered(asked: bool) -> (Sender<Bytes>, HeardOut<Channel<Bytes>>) {
        let (client, body) = Channel::new(1);
        let answering = TaskTracker::new();
        answering.close();
        (client, HeardOut::new(body, asked, answering))
    }

    /// For how many seconds its client can go on sending.
    async fn heard_for(mut client: Sender<Bytes>) -> u64 {
        let started = Instant::now();
        while client.send_data("more".into()).await.is_ok() {
            assert!(started.elapsed().as_secs() < 60, "there is no end to it");
            sleep(Duration::from_millis(100)).await;
        }
        started.elapsed().as_secs()
    }

    #[tokio::test(start_paused = true)]
    async fn the_rest_is_read_for_5_seconds() {
        let (client, body) = answered(true);
        drop(body);
        assert_eq!(heard_for(client).await, 5);

        let (mut client, mut body) = answered(true);
        client.send_data("some".into()).await.expect("it is there");
        body.frame().await.expect("there is one").expect("it came");
        drop(body);
        assert_eq!(heard_for(client).await, 5);
    }

    /// A handler may take minutes, and a client may never stop.
    #[tokio::test(start_paused = true)]
    async fn but_only_once_the_answer_has_begun() {
        let (mut client, body) = Channel::<Bytes>::new(1);
        let answering = TaskTracker::new();
        let answer = answering.track_future(sleep(Duration::from_secs(7)));
        answering.close();
        drop(HeardOut::new(body, true, answering));
        tokio::spawn(answer);

        let started = Instant::now();
        for _ in 0..2 {
            let sent = client.send_data("more".into()).await;
            sent.expect("there is room for one, and later for the other");
        }
        assert_eq!(started.elapsed().as_secs(), 7);
        assert_eq!(heard_for(client).await, 5);
    }

    /// A body that never has to wait for its client, and says when it is
    /// dropped.
    struct Torrent {
        _dropped: oneshot::Sender<()>,
        left: u32,
    }

    impl Body for Torrent {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
            self.left = self.left.checked_sub(1).expect("nothing else runs");
            Poll::Ready(Some(Ok(Frame::data("more".into()))))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_that_sends_as_fast_as_it_can_is_given_no_more() {
        let (_dropped, dropped) = oneshot::channel();
        let left = 10_000_000;
        let answering = TaskTracker::new();
        answering.close();
        drop(HeardOut::new(Torrent { _dropped, left }, true, answering));
        let started = Instant::now();

        let clock = async {
            for _ in 0..6_000 {
                advance(Duration::from_millis(10)).await;
            }
        };
        tokio::select! {
            biased;
            _ = dropped => {}
            () = clock => panic!("it takes more than a minute"),
        }

        assert_eq!(started.elapsed().as_secs(), 5);
    }

    /// It may be about to send its next request.
    #[tokio::test(start_paused = true)]
    async fn a_client_that_was_not_asked_for_the_rest_is_not_waited_for() {
        let (mut client, body) = answered(false);
        drop(body);
        client.send_data("more".into()).await.unwrap_err();

        let (client, mut body) = answered(false);
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(Pin::new(&mut body).poll_frame(&mut cx).is_pending());
        drop(body);
        assert_eq!(heard_for(client).await, 5, "it was asked");
    }

    #[tokio::test]
    async fn nothing_is_left_of_a_body_that_was_read_to_its_end() {
        let answering = TaskTracker::new();
        let full = Full::<Bytes>::from("hello");
        let mut body = HeardOut::new(full, true, answering);
        assert_eq!(body.size_hint().exact(), Some(5));
        assert!(!body.is_end_stream());
        body.frame().await.expect("there is one").expect("it came");
        assert!(body.is_end_stream(), "it says that it holds no more");
        drop(body);

        let (mut client, mut body) = answered(true);
        let trailers = client.send_trailers(HeaderMap::new());
        trailers.await.expect("it is there");
        body.frame().await.expect("there is one").expect("it came");
        assert!(body.is_end_stream(), "nothing comes after the trailers");
        drop(body);

        let (client, mut body) = answered(true);
        drop(client);
        assert!(body.frame().await.is_none());
        assert!(body.frame().await.is_none(), "and it can be asked again");
        assert_eq!(body.size_hint().exact(), Some(0));
        drop(body);

        assert_eq!(Handle::current().metrics().num_alive_tasks(), 0);
    }
}
