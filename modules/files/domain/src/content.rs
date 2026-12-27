use std::{collections::VecDeque, fmt};

use async_trait::async_trait;
use bytes::Bytes;
use kernel::AppError;

/// The most bytes in a piece of a [`Content`] that is in memory already.
const PIECE: usize = 64 * 1024;

/// A [`buffer`] for more bytes than this has pages of its own.
const LARGE: usize = 1024 * 1024;

/// The most that glibc ever takes from a pool, on a system of 64 bits
/// (`DEFAULT_MMAP_THRESHOLD_MAX`, in mallopt(3)).
const POOLED: usize = 32 * 1024 * 1024;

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
    /// The pieces that [`Content::first_bytes`] read, which `next` gives
    /// before it asks the source for more.
    ahead: VecDeque<Bytes>,
    /// `None` once it has ended or failed.
    source: Option<Source>,
}

enum Source {
    Pieces(Box<dyn Pieces>),
    /// What is left of a content that is in memory.
    InMemory(Bytes),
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
            ahead: VecDeque::new(),
            source: Some(Source::Pieces(Box::new(source))),
        }
    }

    /// What `source` holds, in memory: for one that does not say how much
    /// that is. `None` if it is more than `most` bytes.
    pub async fn of_unknown_size(
        mut source: Box<dyn Pieces>,
        most: usize,
    ) -> Result<Option<Self>, AppError> {
        let mut content = buffer(most)?;
        while let Some(piece) = source.next().await? {
            if piece.len() > most - content.len() {
                return Ok(None);
            }
            content.extend_from_slice(&piece);
        }
        Ok(Some(content.into()))
    }

    /// How many bytes it holds, read or not.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The next piece, or `None` after the last one, however often it is
    /// asked. Whoever drops a call before it ends reads no further: the next
    /// one may fail.
    pub async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        match self.ahead.pop_front() {
            Some(piece) => Ok(Some(piece)),
            None => self.next_from_source().await,
        }
    }

    /// The first `n` bytes of what [`Content::next`] has yet to give, or all
    /// of them where it has fewer, without taking them: `next` gives them
    /// still, in the pieces that it would have. Where they are in memory
    /// already, it looks at them there, so that [`Content::collect`] still
    /// takes them without a copy. Otherwise it reads pieces until they hold
    /// `n` bytes, and keeps those pieces in memory until `next` gives them.
    ///
    /// It fails as `next` does, and so where the pieces hold more bytes than
    /// the content was said to, or fewer.
    pub async fn first_bytes(&mut self, n: usize) -> Result<Vec<u8>, AppError> {
        if self.ahead.is_empty()
            && let Some(Source::InMemory(rest)) = &self.source
        {
            return Ok(rest.iter().take(n).copied().collect());
        }
        let mut held: usize = self.ahead.iter().map(Bytes::len).sum();
        while held < n {
            match self.next_from_source().await? {
                Some(piece) => {
                    held += piece.len();
                    self.ahead.push_back(piece);
                }
                None => break,
            }
        }
        let mut first = Vec::with_capacity(n.min(held));
        for piece in &self.ahead {
            first.extend(piece.iter().take(n - first.len()));
        }
        Ok(first)
    }

    /// The next piece from the source, or `None` after the last one, where
    /// what it has brought is counted against the size.
    async fn next_from_source(&mut self) -> Result<Option<Bytes>, AppError> {
        let next = match &mut self.source {
            Some(Source::Pieces(source)) => source.next().await,
            Some(Source::InMemory(rest)) => {
                let piece = rest.split_to(rest.len().min(PIECE));
                Ok((!piece.is_empty()).then_some(piece))
            }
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

    /// All of it, in memory: for what is known to be small. What is there
    /// already is not copied, unless others hold it too.
    pub async fn collect(mut self) -> Result<Vec<u8>, AppError> {
        if self.ahead.is_empty()
            && let Some(Source::InMemory(rest)) = self.source
        {
            return Ok(rest.into());
        }
        let mut content = buffer(usize::try_from(self.size).map_err(AppError::internal)?)?;
        while let Some(piece) = self.next().await? {
            content.extend_from_slice(&piece);
        }
        Ok(content)
    }
}

impl From<Bytes> for Content {
    fn from(content: Bytes) -> Self {
        Self {
            size: content.len() as u64,
            read: 0,
            ahead: VecDeque::new(),
            source: Some(Source::InMemory(content)),
        }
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

/// An empty buffer with room for `size` bytes, for a content, or a part of
/// one, that is in memory as a whole. An error if there is no such room.
///
/// A large one asks for more room than it needs. glibc's allocator takes a
/// buffer of a few MiB from a pool that it has for each thread, and leaves
/// there what is freed, so 24 uploads at once took up to 446 MiB, where 240
/// held their contents (ADR 0150). To one of more than [`POOLED`] it gives
/// pages of its own, which the system has back as soon as it is freed, and
/// pages that nobody writes to take no memory. A system that counts them all
/// the same (`vm.overcommit_memory=2`) may refuse so much: then it gets the
/// room that it needs.
pub fn buffer(size: usize) -> Result<Vec<u8>, AppError> {
    let mut buffer = Vec::new();
    if size > LARGE && buffer.try_reserve_exact(size.max(POOLED + 1)).is_ok() {
        return Ok(buffer);
    }
    buffer.try_reserve_exact(size).map_err(AppError::internal)?;
    Ok(buffer)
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
    async fn its_first_bytes_are_read_and_still_given_in_order() {
        let mut content = content(
            6,
            vec![Some(b"a"), Some(b""), Some(b"bc"), Some(b"d"), Some(b"ef")],
        );

        assert_eq!(content.first_bytes(3).await.unwrap(), b"abc");
        assert_eq!(
            content.first_bytes(4).await.unwrap(),
            b"abcd",
            "again, and more"
        );
        assert_eq!(
            content.first_bytes(2).await.unwrap(),
            b"ab",
            "again, and fewer"
        );

        let mut pieces = Vec::new();
        while let Some(piece) = content.next().await.unwrap() {
            pieces.push(piece);
        }
        assert_eq!(pieces, [&b"a"[..], b"", b"bc", b"d", b"ef"]);
        assert_eq!(content.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn its_first_bytes_are_read_with_no_more_pieces_than_they_need() {
        // Where it is asked for one piece more, it fails: a client that sends
        // slowly would keep the upload waiting for it, or all of a large one
        // would be read into memory.
        let mut pieced = content(6, vec![Some(b"ab"), Some(b"cd"), None]);

        assert_eq!(pieced.first_bytes(4).await.unwrap(), b"abcd");
        assert_eq!(pieced.first_bytes(3).await.unwrap(), b"abc");
        assert_eq!(pieced.next().await.unwrap().unwrap(), "ab");
        assert_eq!(pieced.next().await.unwrap().unwrap(), "cd");
        assert!(pieced.next().await.is_err());

        let mut unread = content(1, vec![None]);
        assert_eq!(unread.first_bytes(0).await.unwrap(), b"");
        assert!(unread.next().await.is_err());
    }

    #[tokio::test]
    async fn the_first_bytes_of_a_shorter_content_are_all_of_it() {
        let mut content = content(3, vec![Some(b"ab"), Some(b"c")]);

        assert_eq!(content.first_bytes(14).await.unwrap(), b"abc");
        assert_eq!(content.collect().await.unwrap(), b"abc");
        let mut nothing = Content::from(Vec::new());
        assert_eq!(nothing.first_bytes(14).await.unwrap(), b"");
        assert_eq!(nothing.next().await.unwrap(), None);
    }

    #[tokio::test]
    async fn reading_its_first_bytes_counts_what_it_reads() {
        let mut over = content(2, vec![Some(b"a"), Some(b"bc")]);
        let err = over.first_bytes(3).await.unwrap_err();
        assert!(
            format!("{err:?}").contains("expected 2 bytes, got 3"),
            "{err:?}"
        );

        let mut short = content(4, vec![Some(b"ab")]);
        let err = short.first_bytes(3).await.unwrap_err();
        assert!(
            format!("{err:?}").contains("expected 4 bytes, got 2"),
            "{err:?}"
        );

        // What it gave before it failed is given, and then the failure again.
        let mut broken = content(5, vec![Some(b"ab"), None]);
        assert!(broken.first_bytes(3).await.is_err());
        assert_eq!(broken.next().await.unwrap().unwrap(), "ab");
        assert!(broken.next().await.is_err());
    }

    #[tokio::test]
    async fn what_is_in_memory_is_looked_at_where_it_is_and_still_gathered_without_a_copy() {
        let whole: Vec<u8> = (0..=255).cycle().take(PIECE + 1).collect();
        let held = whole.clone();
        let place = held.as_ptr();
        let mut content = Content::from(held);

        assert_eq!(content.first_bytes(4).await.unwrap(), [0, 1, 2, 3]);
        assert_eq!(content.first_bytes(PIECE + 2).await.unwrap(), whole);
        let gathered = content.collect().await.unwrap();
        assert_eq!(gathered, whole);
        assert_eq!(gathered.as_ptr(), place, "not copied");

        let mut content = Content::from(whole.clone());
        assert_eq!(content.first_bytes(4).await.unwrap(), [0, 1, 2, 3]);
        assert_eq!(content.next().await.unwrap().unwrap().len(), PIECE);
        // What is left: byte 65,536 of the cycle, a 0.
        assert_eq!(content.first_bytes(4).await.unwrap(), [0]);
        assert_eq!(content.next().await.unwrap().unwrap(), [0].as_slice());
        assert_eq!(content.first_bytes(4).await.unwrap(), b"");
        assert_eq!(content.next().await.unwrap(), None);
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

    #[tokio::test]
    async fn what_is_in_memory_is_gathered_without_a_copy() {
        let whole = b"ada".to_vec();
        let place = whole.as_ptr();

        let gathered = Content::from(whole).collect().await.unwrap();

        assert_eq!(gathered, b"ada");
        assert_eq!(gathered.as_ptr(), place);
    }

    #[tokio::test]
    async fn a_source_of_unknown_size_is_measured_up_to_the_most_it_may_hold() {
        let source = |pieces: Vec<Option<&'static [u8]>>| {
            Box::new(These {
                pieces: pieces.into_iter(),
                done: false,
            })
        };

        let content = Content::of_unknown_size(source(vec![Some(b"he"), Some(b"llo")]), 5).await;
        let content = content.unwrap().expect("it holds no more");
        assert_eq!(content.size(), 5);
        assert_eq!(content.collect().await.unwrap(), b"hello");

        let more = Content::of_unknown_size(source(vec![Some(b"he"), Some(b"llo!")]), 5).await;
        assert!(more.unwrap().is_none());

        let broken = Content::of_unknown_size(source(vec![Some(b"he"), None]), 5).await;
        let err = broken.unwrap_err();
        assert!(format!("{err:?}").contains("the line went dead"), "{err:?}");
    }

    #[test]
    fn a_large_buffer_has_pages_of_its_own_and_a_small_one_the_room_it_needs() {
        assert_eq!(buffer(LARGE).unwrap().capacity(), LARGE);
        assert!(buffer(LARGE + 1).unwrap().capacity() > POOLED);
        assert!(buffer(2 * POOLED).unwrap().capacity() >= 2 * POOLED);

        let err = buffer(usize::MAX).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal, "not an abort");
    }

    #[test]
    fn its_debug_output_holds_no_byte_of_it() {
        let shown = format!("{:?}", Content::from(b"private".to_vec()));

        assert_eq!(shown, "Content { size: 7, read: 0, .. }");
    }
}
