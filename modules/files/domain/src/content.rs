use std::fmt;

use async_trait::async_trait;
use bytes::Bytes;
use kernel::AppError;

/// The most bytes in a piece of a [`Content`] that is in memory already.
const PIECE: usize = 64 * 1024;

/// What a file holds: a number of bytes that is known from the start, given
/// in pieces, one after another, so that nobody has to hold them all.
///
/// A [`BlobStore`](crate::BlobStore) takes one and gives one. It is read
/// once. Reading fails where the pieces hold more bytes than that, or
/// fewer, so that what was cut short on its way never passes for the whole.
pub struct Content {
    size: u64,
    /// How many bytes the pieces have brought so far.
    read: u64,
    /// `None` once it has ended or failed.
    source: Option<Box<dyn Pieces>>,
}

/// Where the bytes of a [`Content`] come from, such as a file, or the body of
/// a request.
#[async_trait]
pub trait Pieces: Send {
    /// The next piece, or `None` after the last one. It is not asked again
    /// after that, nor after an error. A call that is dropped before it ends
    /// may lose its piece, and all that comes after it.
    ///
    /// A piece may be a small part of a buffer, which stays in memory for as
    /// long as the piece does. So whoever keeps pieces copies them.
    async fn next(&mut self) -> Result<Option<Bytes>, AppError>;
}

impl Content {
    /// The `size` bytes that `source` holds.
    pub fn new(size: u64, source: impl Pieces + 'static) -> Self {
        Self {
            size,
            read: 0,
            source: Some(Box::new(source)),
        }
    }

    /// How many bytes it holds, read or not.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The next piece, or `None` after the last one, however often it is
    /// asked. Whoever drops a call before it ends reads no further: the next
    /// one may fail.
    pub async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let next = match &mut self.source {
            Some(source) => source.next().await,
            None => Ok(None),
        };
        if !matches!(next, Ok(Some(_))) {
            self.source = None;
        }
        let piece = next?;
        self.read += piece.as_ref().map_or(0, Bytes::len) as u64;
        if self.read > self.size || (piece.is_none() && self.read < self.size) {
            self.source = None;
            return Err(AppError::internal(format!(
                "expected {} bytes, got {}",
                self.size, self.read
            )));
        }
        Ok(piece)
    }

    /// All of it, in memory: for what is known to be small.
    pub async fn collect(mut self) -> Result<Vec<u8>, AppError> {
        let mut content = Vec::with_capacity(usize::try_from(self.size).unwrap_or_default());
        while let Some(piece) = self.next().await? {
            content.extend_from_slice(&piece);
        }
        Ok(content)
    }
}

impl From<Bytes> for Content {
    fn from(content: Bytes) -> Self {
        Self::new(content.len() as u64, InMemory(content))
    }
}

impl From<Vec<u8>> for Content {
    fn from(content: Vec<u8>) -> Self {
        Bytes::from(content).into()
    }
}

/// Never the bytes, which may be a private document.
impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Content")
            .field("size", &self.size)
            .field("read", &self.read)
            .finish_non_exhaustive()
    }
}

struct InMemory(Bytes);

#[async_trait]
impl Pieces for InMemory {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let piece = self.0.split_to(self.0.len().min(PIECE));
        Ok((!piece.is_empty()).then_some(piece))
    }
}

#[cfg(test)]
mod tests {
    use kernel::ErrorKind;

    use super::*;

    /// Gives these pieces, whatever size they were said to have, and an
    /// error where one is `None`. Panics if it is asked again after that, or
    /// after its end.
    struct These {
        pieces: std::vec::IntoIter<Option<&'static [u8]>>,
        done: bool,
    }

    #[async_trait]
    impl Pieces for These {
        async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
            assert!(!self.done, "asked again");
            let next = self.pieces.next();
            self.done = !matches!(next, Some(Some(_)));
            match next {
                Some(Some(piece)) => Ok(Some(Bytes::from_static(piece))),
                Some(None) => Err(AppError::internal("the line went dead")),
                None => Ok(None),
            }
        }
    }

    fn content(size: u64, pieces: Vec<Option<&'static [u8]>>) -> Content {
        let pieces = pieces.into_iter();
        Content::new(
            size,
            These {
                pieces,
                done: false,
            },
        )
    }

    #[tokio::test]
    async fn gives_its_pieces_in_order_and_then_none() {
        let mut content = content(5, vec![Some(b"he"), Some(b""), Some(b"llo")]);

        let mut pieces = Vec::new();
        while let Some(piece) = content.next().await.unwrap() {
            pieces.push(piece);
        }

        assert_eq!(pieces, [&b"he"[..], b"", b"llo"]);
        assert_eq!(content.next().await.unwrap(), None, "still at its end");
        assert_eq!(content.size(), 5, "what it held at first");
    }

    #[tokio::test]
    async fn fewer_bytes_than_declared_are_an_error_at_the_end() {
        let mut content = content(6, vec![Some(b"he"), Some(b"llo")]);

        assert_eq!(content.next().await.unwrap().unwrap(), "he");
        assert_eq!(content.next().await.unwrap().unwrap(), "llo");
        // However often it is asked.
        for _ in 0..2 {
            let err = content.next().await.unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Internal);
            assert!(
                format!("{err:?}").contains("expected 6 bytes, got 5"),
                "{err:?}"
            );
        }
    }

    #[tokio::test]
    async fn more_bytes_than_declared_are_an_error_at_once() {
        let mut content = content(4, vec![Some(b"he"), Some(b"llo"), Some(b"!")]);

        assert_eq!(content.next().await.unwrap().unwrap(), "he");
        // And its source is not asked for more.
        for _ in 0..2 {
            let err = content.next().await.unwrap_err();
            assert!(
                format!("{err:?}").contains("expected 4 bytes, got 5"),
                "{err:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_source_that_fails_never_passes_for_the_whole() {
        let mut content = content(5, vec![Some(b"he"), None, Some(b"llo")]);

        assert_eq!(content.next().await.unwrap().unwrap(), "he");
        let err = content.next().await.unwrap_err();
        let again = content.next().await.unwrap_err();

        assert!(format!("{err:?}").contains("the line went dead"), "{err:?}");
        assert!(
            format!("{again:?}").contains("expected 5 bytes, got 2"),
            "{again:?}"
        );
    }

    #[tokio::test]
    async fn what_is_in_memory_comes_in_pieces_of_64_kib() {
        let whole: Vec<u8> = (0..=255).cycle().take(2 * PIECE + 1).collect();

        let mut content = Content::from(whole.clone());
        let mut sizes = Vec::new();
        while let Some(piece) = content.next().await.unwrap() {
            sizes.push(piece.len());
        }

        assert_eq!(sizes, [PIECE, PIECE, 1]);
        assert_eq!(
            Content::from(whole.clone()).collect().await.unwrap(),
            whole,
            "in order"
        );
        let nothing = Content::from(Vec::new());
        assert_eq!(nothing.collect().await.unwrap(), b"");
    }

    #[test]
    fn its_debug_output_holds_no_byte_of_it() {
        let shown = format!("{:?}", Content::from(b"private".to_vec()));

        assert_eq!(shown, "Content { size: 7, read: 0, .. }");
    }
}
