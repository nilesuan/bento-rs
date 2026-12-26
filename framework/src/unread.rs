//! Whether a request was answered before all of its body was read.

use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    task::{Context, Poll, ready},
};

use http_body::{Body, Frame, SizeHint};

/// Whether that is so of a connection's last request, whose client may then
/// still be sending it. Any number but [`READ`] says that it is, and counts
/// how often hyper has [looked for more](Unread::nothing_came) since.
#[derive(Debug, Clone, Default)]
pub struct Unread(Arc<AtomicU8>);

const READ: u8 = 0;
const DROPPED: u8 = 1;

/// The most looks at a connection that hyper is about to close: one that had
/// begun as another thread dropped the body, and one for the rest of it.
const LAST_LOOK: u8 = DROPPED + 2;

impl Unread {
    pub fn is_so(&self) -> bool {
        self.0.load(Ordering::Relaxed) != READ
    }

    /// Notes that hyper looked for more from the client, and nothing was
    /// there.
    ///
    /// Once a body is dropped, hyper takes what is there of its rest. Where
    /// that is not all, it never looks again, and closes the connection.
    /// Where it is, as with a small one, hyper waits for the next request, so
    /// it looks each time that it is woken, as it is here.
    pub fn nothing_came(&self, cx: &Context<'_>) {
        match self.0.load(Ordering::Relaxed) {
            READ => {}
            LAST_LOOK.. => self.0.store(READ, Ordering::Relaxed),
            looks => {
                self.0.store(looks + 1, Ordering::Relaxed);
                cx.waker().wake_by_ref();
            }
        }
    }

    /// The body of a new request on the connection, which says it here if it
    /// is dropped before its end.
    pub fn watch<B: Body + Unpin>(&self, body: B) -> Watched<B> {
        self.0.store(READ, Ordering::Relaxed);
        Watched {
            body,
            ended: false,
            unread: self.clone(),
        }
    }
}

/// See [`Unread::watch`].
#[derive(Debug)]
pub struct Watched<B: Body + Unpin> {
    body: B,
    ended: bool,
    unread: Unread,
}

impl<B: Body + Unpin> Body for Watched<B> {
    type Data = B::Data;
    type Error = B::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        let frame = ready!(Pin::new(&mut this.body).poll_frame(cx));
        this.ended = match &frame {
            // Not every reader looks for the end behind the trailers.
            Some(Ok(frame)) => frame.is_trailers(),
            Some(Err(_)) | None => true,
        };
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

impl<B: Body + Unpin> Drop for Watched<B> {
    fn drop(&mut self) {
        if !self.ended && !self.body.is_end_stream() {
            self.unread.0.store(DROPPED, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use axum::{body::Bytes, http::HeaderMap};
    use http_body_util::{BodyExt as _, Channel, Empty, Full};

    use super::*;

    #[tokio::test]
    async fn a_body_that_is_dropped_before_its_end_is_unread() {
        let unread = Unread::default();
        assert!(!unread.is_so());

        drop(unread.watch(Full::<Bytes>::from("hello")));
        assert!(unread.is_so());

        // The next request is another matter, with a body or without.
        drop(unread.watch(Empty::<Bytes>::new()));
        assert!(!unread.is_so());

        let (mut client, body) = Channel::<Bytes>::new(2);
        client.send_data("hello".into()).await.expect("it is there");
        let mut body = unread.watch(body);
        body.frame().await.expect("there is one").expect("it came");
        drop(body);
        assert!(unread.is_so(), "nobody knows that this was the last frame");
    }

    #[tokio::test]
    async fn a_body_that_is_read_to_its_end_is_not() {
        let unread = Unread::default();

        let mut body = unread.watch(Full::<Bytes>::from("hello"));
        assert_eq!(body.size_hint().exact(), Some(5));
        body.frame().await.expect("there is one").expect("it came");
        drop(body);
        assert!(!unread.is_so(), "it said that it holds no more");

        let (mut client, body) = Channel::<Bytes>::new(2);
        client.send_data("hello".into()).await.expect("it is there");
        drop(client);
        let content = unread.watch(body).collect().await.expect("it came");
        assert_eq!(content.to_bytes(), "hello");
        assert!(!unread.is_so());

        let (mut client, body) = Channel::<Bytes>::new(2);
        let trailers = client.send_trailers(HeaderMap::new());
        trailers.await.expect("it is there");
        let mut body = unread.watch(body);
        body.frame().await.expect("there is one").expect("it came");
        drop(body);
        assert!(!unread.is_so(), "nothing comes after the trailers");
    }

    #[test]
    fn nor_is_one_after_which_hyper_goes_on_looking() {
        let unread = Unread::default();
        let cx = Context::from_waker(Waker::noop());

        for looks_before in [0, 1, 7] {
            for _ in 0..looks_before {
                unread.nothing_came(&cx);
                assert!(!unread.is_so(), "no body was dropped");
            }
            drop(unread.watch(Full::<Bytes>::from("hello")));
            for _ in 0..2 {
                unread.nothing_came(&cx);
                assert!(unread.is_so(), "hyper may be about to close");
            }
            unread.nothing_came(&cx);
            assert!(!unread.is_so(), "it waits for the next request");
        }
    }
}
