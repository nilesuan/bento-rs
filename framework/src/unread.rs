//! Hears out a client that is still sending as its request is answered.

use std::{
    future::poll_fn,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll, Waker, ready},
    time::Duration,
};

use axum::http::{
    HeaderValue, Request, Response,
    header::{CONNECTION, EXPECT},
};
use http_body::{Body, Frame, SizeHint};
use tokio::{
    task::{coop::consume_budget, yield_now},
    time::timeout,
};

/// How long what comes of a request behind its answer is read, at most.
const TO_BE_HEARD: Duration = Duration::from_secs(5);

/// What is left of a request's body once the request has its answer
/// ([ADR 0149]).
///
/// hyper closes the connection behind the answer if there is any. The kernel
/// resets one that is closed with something unread, or that still gets
/// something after, and a client that is still sending may meet that before
/// it has read its answer.
///
/// [ADR 0149]: ../../docs/adr/0149-hear-out-a-client-that-is-answered-early.md
#[derive(Debug)]
pub struct Rest<B>(Arc<Mutex<Option<B>>>);

/// A request's body, which leaves what was not read of it to the [`Rest`], if
/// it is dropped before the request has its answer, and otherwise to hyper.
#[derive(Debug)]
pub struct Watched<B: Body + Unpin> {
    /// `None` once it has ended.
    body: Option<B>,
    rest: Weak<Mutex<Option<B>>>,
}

/// The request, and what will be left of it.
pub fn watch<B: Body + Unpin>(request: Request<B>) -> (Request<Watched<B>>, Rest<B>) {
    let rest = Rest(Arc::default());
    // Its client may wait to be asked for the body, with a `100 Continue`, and
    // never send it once it has its answer. hyper closes that connection too.
    let left_to = if request.headers().contains_key(EXPECT) {
        Weak::new()
    } else {
        Arc::downgrade(&rest.0)
    };
    let request = request.map(|body| Watched {
        body: Some(body),
        rest: left_to,
    });
    (request, rest)
}

impl<B: Body + Send + Unpin + 'static> Rest<B> {
    /// Reads it in the background, and throws it away, if the client has not
    /// sent all of it yet. The answer then says that the connection closes,
    /// as it does once this is over: a proxy that took the request for sent
    /// could send another client's next, of which the server would take a
    /// part for the rest of this one, and the other part for a request.
    pub async fn hear_out<T>(self, answer: &mut Response<T>) {
        let left = self.0.lock().ok().and_then(|mut rest| rest.take());
        let Some(body) = left else { return };
        let mut body = Watched {
            body: Some(body),
            rest: Weak::new(),
        };
        // hyper reads one frame ahead, and may find the end of a small body
        // once its task runs again.
        yield_now().await;
        if body.is_over() {
            return;
        }
        let headers = answer.headers_mut();
        headers.insert(CONNECTION, HeaderValue::from_static("close"));
        tokio::spawn(timeout(TO_BE_HEARD, async move {
            while poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
                .await
                .is_some()
            {
                // Such a body may never have to wait for its client.
                consume_budget().await;
            }
        }));
    }
}

impl<B: Body + Unpin> Watched<B> {
    /// Whether it ends with what has come of it, of which this takes a frame.
    fn is_over(&mut self) -> bool {
        if !self.is_end_stream() {
            let mut cx = Context::from_waker(Waker::noop());
            let _ = Pin::new(&mut *self).poll_frame(&mut cx);
        }
        self.is_end_stream()
    }
}

impl<B: Body + Unpin> Body for Watched<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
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

impl<B: Body + Unpin> Drop for Watched<B> {
    fn drop(&mut self) {
        // Once the frame that it holds is taken, hyper reads on, and where
        // that was all, it sees whether the client goes while it waits.
        if let Some(rest) = self.rest.upgrade()
            && !self.is_over()
            && let Ok(mut rest) = rest.lock()
        {
            *rest = self.body.take();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::{body::Bytes, http::HeaderMap};
    use http_body_util::{BodyExt as _, Channel, Full, channel::Sender};
    use tokio::{
        runtime::Handle,
        sync::oneshot,
        time::{Instant, advance, sleep},
    };

    use super::*;

    /// Whether the answer to a request says that the connection closes, once
    /// `handler` has dropped its body.
    async fn closes<B, H>(rest: Rest<B>, request: Request<Watched<B>>, handler: H) -> bool
    where
        B: Body + Send + Unpin + 'static,
        H: AsyncFnOnce(Watched<B>),
    {
        handler(request.into_body()).await;
        let mut answer = Response::new(());
        rest.hear_out(&mut answer).await;
        answer
            .headers()
            .get(CONNECTION)
            .is_some_and(|value| value == "close")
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
    async fn a_client_that_is_still_sending_is_heard_for_5_seconds() {
        let (client, body) = Channel::<Bytes>::new(1);
        let (request, rest) = watch(Request::new(body));
        assert!(closes(rest, request, async |body| drop(body)).await);
        assert_eq!(heard_for(client).await, 5);

        let (mut client, body) = Channel::<Bytes>::new(1);
        client.send_data("some".into()).await.expect("it is there");
        let (request, rest) = watch(Request::new(body));
        let takes_some = async |mut body: Watched<_>| {
            body.frame().await.expect("there is one").expect("it came");
        };
        assert!(closes(rest, request, takes_some).await);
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
    async fn nor_is_one_heard_for_longer_that_sends_as_fast_as_it_can() {
        let (_dropped, dropped) = oneshot::channel();
        let left = 10_000_000;
        let (request, rest) = watch(Request::new(Torrent { _dropped, left }));
        assert!(closes(rest, request, async |body| drop(body)).await);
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

    /// A handler may take minutes, and a client may never stop.
    #[tokio::test(start_paused = true)]
    async fn before_the_answer_no_more_than_a_frame_is_read() {
        let (mut client, body) = Channel::<Bytes>::new(1);
        client.send_data("1".into()).await.expect("there is room");
        let (request, rest) = watch(Request::new(body));
        let mut read = 0;
        let takes_long = async |body| {
            drop(body);
            for _ in 0..3 {
                let sent = client.send_data("more".into());
                let sent = timeout(Duration::from_secs(600), sent).await;
                read += u32::from(sent.is_ok());
            }
        };
        assert!(closes(rest, request, takes_long).await);
        assert_eq!(read, 1);
        assert_eq!(heard_for(client).await, 5);
    }

    /// A body that hyper asks the client for, once it is looked at.
    struct Unasked;

    impl Body for Unasked {
        type Data = Bytes;
        type Error = Infallible;

        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
            panic!("the client is asked for it");
        }
    }

    #[tokio::test]
    async fn some_is_left_to_hyper() {
        let waits = Request::builder().header(EXPECT, "100-continue");
        let (request, rest) = watch(waits.body(Unasked).expect("a request"));
        assert!(!closes(rest, request, async |body| drop(body)).await);

        let (mut client, body) = Channel::<Bytes>::new(1);
        let (request, rest) = watch(Request::new(body));
        let mut kept = None;
        assert!(!closes(rest, request, async |body| kept = Some(body)).await);
        drop(kept);
        client.send_data("more".into()).await.unwrap_err();
    }

    #[tokio::test]
    async fn a_request_that_was_read_to_its_end_has_no_rest() {
        let (request, rest) = watch(Request::new(Full::<Bytes>::from("hello")));
        let takes_it = async |mut body: Watched<_>| {
            assert_eq!(body.size_hint().exact(), Some(5));
            assert!(!body.is_end_stream());
            body.frame().await.expect("there is one").expect("it came");
            assert!(body.is_end_stream(), "it says that it holds no more");
        };
        assert!(!closes(rest, request, takes_it).await);

        let (mut client, body) = Channel::<Bytes>::new(1);
        let trailers = client.send_trailers(HeaderMap::new());
        trailers.await.expect("it is there");
        let (request, rest) = watch(Request::new(body));
        let takes_the_trailers = async |mut body: Watched<_>| {
            body.frame().await.expect("there is one").expect("it came");
            assert!(body.is_end_stream(), "nothing comes after the trailers");
        };
        assert!(!closes(rest, request, takes_the_trailers).await);

        let (client, body) = Channel::<Bytes>::new(1);
        drop(client);
        let (request, rest) = watch(Request::new(body));
        let looks_twice = async |mut body: Watched<_>| {
            assert!(body.frame().await.is_none());
            assert!(body.frame().await.is_none(), "it can be asked again");
            assert_eq!(body.size_hint().exact(), Some(0));
        };
        assert!(!closes(rest, request, looks_twice).await);

        assert_eq!(Handle::current().metrics().num_alive_tasks(), 0);
    }

    #[tokio::test]
    async fn nor_has_one_that_had_come_whole() {
        let (request, rest) = watch(Request::new(Full::<Bytes>::from("hello")));
        assert!(!closes(rest, request, async |body| drop(body)).await);

        let (mut client, body) = Channel::<Bytes>::new(2);
        client
            .send_data("a frame".into())
            .await
            .expect("it is there");
        client
            .send_trailers(HeaderMap::new())
            .await
            .expect("they are there");
        let (request, rest) = watch(Request::new(body));
        assert!(!closes(rest, request, async |body| drop(body)).await);

        assert_eq!(Handle::current().metrics().num_alive_tasks(), 0);
    }
}
