use std::{error::Error, iter::successors};

use axum::{
    RequestExt as _,
    body::{Body, HttpBody as _},
    extract::{FromRequest, Request},
};
use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt as _, LengthLimitError, combinators::Fuse};
use kernel::AppError;

use crate::{
    ApiError,
    extract::{too_large, unreadable},
};

/// How many bytes each block holds, but for the last.
const BLOCK: usize = 64 * 1024;

/// The raw body, a block of 64 KiB at a time, so that no more of it is in
/// memory: for a route that passes a large body on. [`Bytes`](crate::Bytes)
/// has it whole.
///
/// The route's limit holds here too (`axum::extract::DefaultBodyLimit::max`).
/// A body that says it is larger (`Content-Length`) becomes a 413 problem
/// response (`request.too_large`) before any of it is read. One that does not
/// say how large it is fails once it has gone over the limit.
///
/// Nothing else is read before the handler asks for it, so a handler can
/// still refuse the request. Then the client that waits to be asked for its
/// body (`Expect: 100-continue`) never sends it.
pub struct Blocks {
    size: Option<u64>,
    body: Fuse<Body>,
    /// What came with the last block and had no room in it.
    rest: Bytes,
}

impl Blocks {
    /// How many bytes the body holds, if the client says so.
    pub fn size(&self) -> Option<u64> {
        self.size
    }

    /// The next block, or `None` after the last one. A body that breaks off
    /// is an error, `request.invalid_body`.
    ///
    /// Each is a buffer of its own. What hyper hands over is a slice of the
    /// buffer that it read into, which is 8 KiB or more however little
    /// arrived: whoever kept those of a body that is sent a byte at a time
    /// would hold thousands of times its size (KI-58), and whoever wrote
    /// each to a file would write as often.
    pub async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let mut block = BytesMut::with_capacity(BLOCK);
        while block.len() < BLOCK {
            if self.rest.is_empty() {
                let Some(frame) = self.body.frame().await else {
                    break;
                };
                // A frame of trailers holds nothing of the body.
                self.rest = frame.map_err(refusal)?.into_data().unwrap_or_default();
            }
            let fits = self.rest.len().min(BLOCK - block.len());
            block.extend_from_slice(&self.rest.split_to(fits));
        }
        Ok((!block.is_empty()).then(|| block.freeze()))
    }
}

impl<S: Send + Sync> FromRequest<S> for Blocks {
    type Rejection = ApiError;

    async fn from_request(request: Request, _: &S) -> Result<Self, Self::Rejection> {
        let size = request.body().size_hint().exact();
        let body = request.into_limited_body().fuse();
        // Behind the limit, a body never says that it is larger than that.
        if size != body.size_hint().exact() {
            return Err(too_large().into());
        }
        Ok(Self {
            size,
            body,
            rest: Bytes::new(),
        })
    }
}

fn refusal(err: axum::Error) -> AppError {
    let mut causes = successors(Some(&err as &dyn Error), |&err| err.source());
    if causes.any(|cause| cause.is::<LengthLimitError>()) {
        too_large()
    } else {
        unreadable(format!("could not read the request body: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use axum::extract::DefaultBodyLimit;
    use http_body_util::{Channel, Full};
    use kernel::ErrorKind;

    use super::*;

    const LIMIT: usize = 200_000;

    /// `body`, sent to a route that takes [`LIMIT`] bytes.
    async fn blocks_of(body: Body) -> Result<Blocks, AppError> {
        let mut request = Request::new(body);
        DefaultBodyLimit::max(LIMIT).apply(&mut request);
        let blocks = Blocks::from_request(request, &()).await;
        blocks.map_err(|ApiError(err)| err)
    }

    /// A body of `content`, which comes in `pieces` of this many bytes, and
    /// then ends, or breaks off if `end` is an error.
    async fn sent(content: &[u8], pieces: &[usize], end: io::Result<()>) -> Body {
        let (mut sender, body) = Channel::new(pieces.len());
        let mut content = Bytes::copy_from_slice(content);
        for &piece in pieces {
            let sent = sender.send_data(content.split_to(piece)).await;
            sent.expect("the body is there");
        }
        if let Err(err) = end {
            sender.abort(err);
        }
        Body::new(body)
    }

    #[tokio::test]
    async fn a_body_comes_in_blocks_of_64_kib() {
        let content: Vec<u8> = (0..=250).cycle().take(140_005).collect();
        let body = sent(&content, &[1, 40_000, 100_000, 4], Ok(())).await;
        let mut blocks = blocks_of(body).await.expect("it is under the limit");

        assert_eq!(blocks.size(), None);
        let mut sizes = Vec::new();
        let mut came = Vec::new();
        while let Some(block) = blocks.next().await.expect("it is whole") {
            sizes.push(block.len());
            came.extend_from_slice(&block);
        }
        assert_eq!(sizes, [BLOCK, BLOCK, 140_005 - 2 * BLOCK]);
        assert_eq!(came, content);
    }

    /// Says that it holds `size` bytes, and must not be read.
    fn unread(size: usize) -> Body {
        Body::new(Full::from(vec![0; size]).inspect_frame(|_| panic!("it is read")))
    }

    #[tokio::test]
    async fn a_body_that_says_it_is_over_the_limit_is_refused_unread() {
        let Err(over) = blocks_of(unread(LIMIT + 1)).await else {
            panic!("it is over the limit");
        };
        assert_eq!(over.kind(), ErrorKind::TooLarge);
        assert_eq!(over.code(), "request.too_large");

        let at_the_limit = blocks_of(unread(LIMIT)).await.expect("it may");
        assert_eq!(at_the_limit.size(), Some(LIMIT as u64));
    }

    #[tokio::test]
    async fn a_body_that_does_not_say_how_large_it_is_fails_past_the_limit() {
        let content = vec![0; LIMIT + 1];
        let body = sent(&content, &[100_000, LIMIT - 99_999], Ok(())).await;
        let mut blocks = blocks_of(body).await.expect("nobody knows yet");

        blocks.next().await.expect("the first block is under it");
        let over = blocks.next().await.expect_err("the second is not");
        assert_eq!(over.kind(), ErrorKind::TooLarge);
        assert_eq!(over.code(), "request.too_large");
    }

    #[tokio::test]
    async fn a_body_that_breaks_off_is_an_error_and_never_its_end() {
        let dead = io::Error::other("the line went dead");
        let body = sent(b"hello", &[5], Err(dead)).await;
        let mut blocks = blocks_of(body).await.expect("nobody knows yet");

        let err = blocks.next().await.expect_err("it breaks off");

        assert_eq!(err.kind(), ErrorKind::Validation);
        assert_eq!(err.code(), "request.invalid_body");
        assert!(err.to_string().contains("the line went dead"), "{err}");
    }
}
