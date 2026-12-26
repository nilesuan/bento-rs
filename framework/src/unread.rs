//! Tells whether a client is still sending as its request is answered.

use std::{
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll, Waker, ready},
};

use axum::http::{Request, header::EXPECT};
use http_body::{Body, Frame, SizeHint};
use tokio::task::yield_now;

/// What was not read of a request's body before the request had its answer
/// ([ADR 0149]).
///
/// [ADR 0149]: ../../docs/adr/0149-hear-out-a-client-that-is-answered-early.md
#[derive(Debug)]
pub struct Rest<B: Body + Unpin>(Arc<Mutex<Option<Watched<B>>>>);

/// A request's body, which leaves itself to the [`Rest`] where it is dropped
/// before its end.
#[derive(Debug)]
pub struct Watched<B: Body + Unpin> {
    /// `None` once it has ended.
    body: Option<B>,
    /// Whether its client was asked for it, or does not wait to be.
    asked: bool,
    /// Gone once the request has its answer.
    rest: Weak<Mutex<Option<Self>>>,
}

/// The request, and what will be left of it.
pub fn watch<B: Body + Unpin>(request: Request<B>) -> (Request<Watched<B>>, Rest<B>) {
    let rest = Rest(Arc::default());
    let asked = !request.headers().contains_key(EXPECT);
    let request = request.map(|body| Watched {
        body: Some(body),
        asked,
        rest: Arc::downgrade(&rest.0),
    });
    (request, rest)
}

impl<B: Body + Unpin> Rest<B> {
    /// Whether the client has not sent all of it by now.
    pub async fn still_comes(self) -> bool {
        let left = self.0.lock().ok().and_then(|mut rest| rest.take());
        let Some(mut body) = left else { return false };
        // hyper reads one frame ahead, and may find the end of a small body
        // once its task runs again.
        yield_now().await;
        !body.is_over()
    }
}

impl<B: Body + Unpin> Watched<B> {
    /// Whether it ends with what has come of it, of which this takes a frame.
    fn is_over(&mut self) -> bool {
        // Otherwise hyper would ask the client for it, with a `100 Continue`.
        if self.asked && !self.is_end_stream() {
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

impl<B: Body + Unpin> Drop for Watched<B> {
    fn drop(&mut self) {
        // Once the frame that it holds is taken, hyper reads on, and where
        // that was all, it sees whether the client goes while it waits.
        if let Some(rest) = self.rest.upgrade()
            && !self.is_over()
            && let Ok(mut rest) = rest.lock()
        {
            *rest = Some(Self {
                body: self.body.take(),
                asked: self.asked,
                rest: Weak::new(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use axum::{body::Bytes, http::HeaderMap};
    use http_body_util::{BodyExt as _, Channel, Full};

    use super::*;

    /// Whether any of a request is to come once `handler` is done with it.
    async fn is_to_come<B, H>(request: Request<B>, handler: H) -> bool
    where
        B: Body + Unpin,
        H: AsyncFnOnce(Watched<B>),
    {
        let (request, rest) = watch(request);
        handler(request.into_body()).await;
        rest.still_comes().await
    }

    #[tokio::test]
    async fn a_client_may_not_have_sent_all_of_a_request() {
        let (_client, body) = Channel::<Bytes>::new(1);
        assert!(is_to_come(Request::new(body), async |body| drop(body)).await);

        let (mut client, body) = Channel::<Bytes>::new(1);
        client
            .send_data("some".into())
            .await
            .expect("there is room");
        let takes_some = async |mut body: Watched<_>| {
            body.frame().await.expect("there is one").expect("it came");
        };
        assert!(is_to_come(Request::new(body), takes_some).await);
    }

    #[tokio::test]
    async fn nothing_is_to_come_of_one_that_was_read_to_its_end() {
        let request = Request::new(Full::<Bytes>::from("hello"));
        let takes_it = async |mut body: Watched<_>| {
            assert_eq!(body.size_hint().exact(), Some(5));
            assert!(!body.is_end_stream());
            body.frame().await.expect("there is one").expect("it came");
            assert!(body.is_end_stream(), "it says that it holds no more");
        };
        assert!(!is_to_come(request, takes_it).await);

        let (mut client, body) = Channel::<Bytes>::new(1);
        let trailers = client.send_trailers(HeaderMap::new());
        trailers.await.expect("there is room");
        let takes_the_trailers = async |mut body: Watched<_>| {
            body.frame().await.expect("there is one").expect("it came");
            assert!(body.is_end_stream(), "nothing comes after the trailers");
        };
        assert!(!is_to_come(Request::new(body), takes_the_trailers).await);

        let (client, body) = Channel::<Bytes>::new(1);
        drop(client);
        let looks_twice = async |mut body: Watched<_>| {
            assert!(body.frame().await.is_none());
            assert!(body.frame().await.is_none(), "it can be asked again");
            assert_eq!(body.size_hint().exact(), Some(0));
        };
        assert!(!is_to_come(Request::new(body), looks_twice).await);
    }

    /// Its end is a frame of its own, as that of a chunked one is.
    async fn a_frame_and_the_end() -> Channel<Bytes> {
        let (mut client, body) = Channel::<Bytes>::new(2);
        client
            .send_data("some".into())
            .await
            .expect("there is room");
        let trailers = client.send_trailers(HeaderMap::new());
        trailers.await.expect("there is room");
        body
    }

    #[tokio::test]
    async fn nor_of_a_small_one_that_had_come_whole() {
        let request = Request::new(Full::<Bytes>::from("hello"));
        assert!(!is_to_come(request, async |body| drop(body)).await);

        let request = Request::new(a_frame_and_the_end().await);
        assert!(!is_to_come(request, async |body| drop(body)).await);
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
    async fn a_client_that_waits_to_be_asked_is_not() {
        let waits = Request::builder().header(EXPECT, "100-continue");
        let request = waits.body(Unasked).expect("a request");
        assert!(is_to_come(request, async |body| drop(body)).await);

        // Unless its handler has done so.
        let waits = Request::builder().header(EXPECT, "100-continue");
        let request = waits.body(a_frame_and_the_end().await);
        let takes_some = async |mut body: Watched<_>| {
            body.frame().await.expect("there is one").expect("it came");
        };
        assert!(!is_to_come(request.expect("a request"), takes_some).await);
    }
}
