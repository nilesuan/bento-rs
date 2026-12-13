//! Keyset pagination, also called seek or cursor pagination.
//!
//! A page starts next to an item that the client names with a cursor, never
//! at an offset. Rows added or removed between two requests do not shift the
//! next page, so no item is skipped or shown twice. A deep page costs what
//! the first one does, since the database seeks to the cursor in an index
//! instead of reading and dropping the rows before it.
//!
//! A list has one order, with a unique key: usually [`TimeAndId`], when
//! each item was created and its id. An adapter reads one row more than the
//! page holds, in the request's [`Direction`], and [`PageRequest::page`]
//! turns those rows into a [`Page`]. In memory, [`PageRequest::read`] does
//! both.

use std::{cmp::Ordering, fmt};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use uuid::Uuid;

use crate::{AppError, Timestamp};

/// Which page of a list to read: up to `limit` items, from one end of the
/// list or next to a cursor. Build it at the edge, with [`PageRequest::new`]
/// or [`PageRequest::connection`], so that use cases never see a bad size or
/// a cursor that cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    limit: u32,
    direction: Direction,
    cursor: Option<Cursor>,
}

/// Which way a page reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// From the start of the list, or after the cursor: the next page.
    Forward,
    /// From the end of the list, or before the cursor: the previous page.
    Backward,
}

impl PageRequest {
    pub const DEFAULT_LIMIT: u32 = 20;
    pub const MAX_LIMIT: u32 = 100;

    /// The first `limit` items of the list.
    pub fn first(limit: u32) -> Result<Self, AppError> {
        Self::build(limit, Direction::Forward, None)
    }

    /// The `limit` items after `cursor`.
    pub fn after(cursor: Cursor, limit: u32) -> Result<Self, AppError> {
        Self::build(limit, Direction::Forward, Some(cursor))
    }

    /// The last `limit` items of the list.
    pub fn last(limit: u32) -> Result<Self, AppError> {
        Self::build(limit, Direction::Backward, None)
    }

    /// The `limit` items before `cursor`.
    pub fn before(cursor: Cursor, limit: u32) -> Result<Self, AppError> {
        Self::build(limit, Direction::Backward, Some(cursor))
    }

    /// A page as a REST client asks for one: `limit`, as the query string
    /// has it, and the cursor that it was given, as `after` for the next
    /// page or `before` for the previous. A limit that is not a whole
    /// number from 1 to [`MAX_LIMIT`](Self::MAX_LIMIT), such as `-1`, fails
    /// with `page.invalid_limit`.
    pub fn new(
        limit: Option<&str>,
        after: Option<&str>,
        before: Option<&str>,
    ) -> Result<Self, AppError> {
        let limit = match limit {
            None => Self::DEFAULT_LIMIT,
            Some(limit) => limit.parse().map_err(|_| invalid_limit())?,
        };
        match (after, before) {
            (None, None) => Self::first(limit),
            (Some(after), None) => Self::after(Cursor::parse(after)?, limit),
            (None, Some(before)) => Self::before(Cursor::parse(before)?, limit),
            (Some(_), Some(_)) => Err(invalid_cursor("send `after` or `before`, not both")),
        }
    }

    /// A page as a GraphQL connection asks for one: `first` items, after
    /// `after` if given, or the `last` items, before `before` if given.
    pub fn connection(
        first: Option<i32>,
        after: Option<&str>,
        last: Option<i32>,
        before: Option<&str>,
    ) -> Result<Self, AppError> {
        let backward = last.is_some() || before.is_some();
        if backward && (first.is_some() || after.is_some()) {
            return Err(invalid_cursor(
                "page forward with `first` and `after`, or back with `last` and `before`, \
                 not both",
            ));
        }
        let limit = match if backward { last } else { first } {
            None => Self::DEFAULT_LIMIT,
            Some(limit) => u32::try_from(limit).map_err(|_| invalid_limit())?,
        };
        if backward {
            match before {
                None => Self::last(limit),
                Some(before) => Self::before(Cursor::parse(before)?, limit),
            }
        } else {
            match after {
                None => Self::first(limit),
                Some(after) => Self::after(Cursor::parse(after)?, limit),
            }
        }
    }

    fn build(limit: u32, direction: Direction, cursor: Option<Cursor>) -> Result<Self, AppError> {
        if !(1..=Self::MAX_LIMIT).contains(&limit) {
            return Err(invalid_limit());
        }
        Ok(Self {
            limit,
            direction,
            cursor,
        })
    }

    /// How many items the page holds at most.
    pub fn limit(&self) -> u32 {
        self.limit
    }

    /// How many rows an adapter reads: one more than the page holds, so
    /// that the page knows whether another one follows.
    pub fn fetch(&self) -> u32 {
        self.limit + 1
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }

    pub fn cursor(&self) -> Option<&Cursor> {
        self.cursor.as_ref()
    }

    /// Where the page starts, as the list's key: `None` at an end of the
    /// list. Fails with `page.invalid_cursor` if the cursor does not hold a
    /// key of this kind, such as a cursor of a list in another order.
    pub fn position<K: CursorKey>(&self) -> Result<Option<K>, AppError> {
        self.cursor.as_ref().map(K::from_cursor).transpose()
    }

    /// Turns the rows read for this request into its page, in the list's
    /// order. `rows` are as the adapter read them: at most [`fetch`] of
    /// them, past the cursor, in the request's direction (ascending keys
    /// forward, descending backward). `key` gives each item's place in the
    /// list, from which its cursor is made.
    ///
    /// [`fetch`]: Self::fetch
    pub fn page<T, K: CursorKey>(&self, mut rows: Vec<T>, key: impl Fn(&T) -> K) -> Page<T> {
        let more = rows.len() > self.limit as usize;
        rows.truncate(self.limit as usize);
        self.assemble(rows, more, key)
    }

    /// As [`page`](Self::page), for rows that `convert` turns into items,
    /// such as database rows into entities. Only the rows on the page are
    /// converted: the one read past it only says that another page follows,
    /// and a row there that cannot be converted fails nothing.
    pub fn try_page<R, T, K: CursorKey>(
        &self,
        mut rows: Vec<R>,
        convert: impl FnMut(R) -> Result<T, AppError>,
        key: impl Fn(&T) -> K,
    ) -> Result<Page<T>, AppError> {
        let more = rows.len() > self.limit as usize;
        rows.truncate(self.limit as usize);
        let items = rows.into_iter().map(convert).collect::<Result<_, _>>()?;
        Ok(self.assemble(items, more, key))
    }

    /// `rows`, the page's items in the request's direction, and whether
    /// more were read past them, as a page in the list's order.
    fn assemble<T, K: CursorKey>(
        &self,
        mut rows: Vec<T>,
        more: bool,
        key: impl Fn(&T) -> K,
    ) -> Page<T> {
        let from_cursor = self.cursor.is_some();
        let (has_next, has_previous) = match self.direction {
            Direction::Forward => (more, from_cursor),
            Direction::Backward => {
                rows.reverse();
                (from_cursor, more)
            }
        };
        Page {
            cursors: rows.iter().map(|row| key(row).to_cursor()).collect(),
            items: rows,
            has_next,
            has_previous,
        }
    }

    /// Reads this page from items held in memory, as a database reads it
    /// from an index: `key` gives each item's place in the list's order.
    pub fn read<T, K>(
        &self,
        items: impl IntoIterator<Item = T>,
        key: impl Fn(&T) -> K,
    ) -> Result<Page<T>, AppError>
    where
        K: CursorKey + Ord,
    {
        let position = self.position::<K>()?;
        let past = match self.direction {
            Direction::Forward => Ordering::Greater,
            Direction::Backward => Ordering::Less,
        };
        let mut rows: Vec<(K, T)> = items
            .into_iter()
            .map(|item| (key(&item), item))
            .filter(|(at, _)| {
                position
                    .as_ref()
                    .is_none_or(|position| at.cmp(position) == past)
            })
            .collect();
        rows.sort_by(|(a, _), (b, _)| a.cmp(b));
        if self.direction == Direction::Backward {
            rows.reverse();
        }
        rows.truncate(self.fetch() as usize);
        let rows = rows.into_iter().map(|(_, item)| item).collect();
        Ok(self.page(rows, key))
    }
}

impl PageRequest {
    /// Merges `pages`, each read for this request from a list of its own,
    /// such as each module's records of changes, into the page that this
    /// request reads from all the lists as one. The lists share one order,
    /// which `key` gives, and no two of their items have the same key: a
    /// cursor of the merged list is then a cursor of each list.
    ///
    /// Each list gave at most `limit` items next to the cursor, so the
    /// merged page is the `limit` of them nearest to it. More follow when
    /// more were read than fit, or when any list had more.
    pub fn merge<T, K>(
        &self,
        pages: impl IntoIterator<Item = Page<T>>,
        key: impl Fn(&T) -> K,
    ) -> Page<T>
    where
        K: CursorKey + Ord,
    {
        let mut more = false;
        let mut rows: Vec<(K, T)> = Vec::new();
        for page in pages {
            more |= match self.direction {
                Direction::Forward => page.has_next,
                Direction::Backward => page.has_previous,
            };
            rows.extend(page.items.into_iter().map(|item| (key(&item), item)));
        }
        rows.sort_by(|(a, _), (b, _)| a.cmp(b));
        let limit = self.limit as usize;
        if rows.len() > limit {
            more = true;
            match self.direction {
                // A page forward starts next to the cursor, or at the start.
                Direction::Forward => rows.truncate(limit),
                // A page back ends next to the cursor, or at the end.
                Direction::Backward => {
                    let before = rows.len() - limit;
                    rows.drain(..before);
                }
            }
        }
        let from_cursor = self.cursor.is_some();
        let (has_next, has_previous) = match self.direction {
            Direction::Forward => (more, from_cursor),
            Direction::Backward => (from_cursor, more),
        };
        let (cursors, items) = rows
            .into_iter()
            .map(|(at, item)| (at.to_cursor(), item))
            .unzip();
        Page {
            items,
            cursors,
            has_next,
            has_previous,
        }
    }
}

impl Default for PageRequest {
    /// The first [`DEFAULT_LIMIT`](Self::DEFAULT_LIMIT) items.
    fn default() -> Self {
        Self {
            limit: Self::DEFAULT_LIMIT,
            direction: Direction::Forward,
            cursor: None,
        }
    }
}

/// One page of a list, in the list's order, with a cursor for each item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page<T> {
    items: Vec<T>,
    cursors: Vec<Cursor>,
    has_next: bool,
    has_previous: bool,
}

impl<T> Page<T> {
    /// A page with no items and nothing on either side: the only page of
    /// an empty list, as a fake repository might return it.
    pub fn empty() -> Self {
        Self {
            items: Vec::new(),
            cursors: Vec::new(),
            has_next: false,
            has_previous: false,
        }
    }

    pub fn items(&self) -> &[T] {
        &self.items
    }

    pub fn into_items(self) -> Vec<T> {
        self.items
    }

    /// Each item with its cursor, which reads the items after it or before it.
    pub fn into_edges(self) -> impl Iterator<Item = (Cursor, T)> {
        self.cursors.into_iter().zip(self.items)
    }

    /// Whether items follow this page.
    pub fn has_next(&self) -> bool {
        self.has_next
    }

    /// Whether items come before this page. Paging forward, it is true
    /// whenever the page was read from a cursor, without a look at what is
    /// there: if every item before was removed since, the previous page is
    /// empty. Paging back, [`has_next`](Self::has_next) is the same.
    pub fn has_previous(&self) -> bool {
        self.has_previous
    }

    /// The cursor to send as `after` for the next page: `None` on the last
    /// page, and on an empty one.
    pub fn next_cursor(&self) -> Option<&Cursor> {
        self.cursors.last().filter(|_| self.has_next)
    }

    /// The cursor to send as `before` for the previous page: `None` on the
    /// first page, and on an empty one.
    pub fn previous_cursor(&self) -> Option<&Cursor> {
        self.cursors.first().filter(|_| self.has_previous)
    }

    /// The same page, with each item changed by `f`: an entity into its view.
    pub fn map<U>(self, f: impl FnMut(T) -> U) -> Page<U> {
        Page {
            items: self.items.into_iter().map(f).collect(),
            cursors: self.cursors,
            has_next: self.has_next,
            has_previous: self.has_previous,
        }
    }
}

/// A position in a list, which a page gives for each of its items, and
/// which the client sends back, as `after` or `before`, for the next page
/// or the previous one.
///
/// Opaque: clients must not read or build one, as what it holds may change.
/// It is not a secret either. It says only where an item is in the list's
/// order, and every list checks who may see what it returns.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Cursor(String);

impl Cursor {
    /// The first byte of every cursor: how the rest is laid out.
    const VERSION: u8 = 1;
    /// The longest cursor accepted, so that no request makes the server
    /// decode much.
    const MAX_LEN: usize = 128;
    /// The most a key may hold: 128 characters of base64 are 96 bytes,
    /// less the version and the kind.
    pub const MAX_PAYLOAD: usize = 94;

    /// Reads a cursor that a client sent. Fails with `page.invalid_cursor`
    /// if it is malformed, too long or of an unknown version, and the list
    /// fails the same way when it holds a key of another kind. Whether a
    /// page gave it is not checked, and need not be: a cursor is only a
    /// position, and the list checks who may see what it returns.
    pub fn parse(value: &str) -> Result<Self, AppError> {
        let not_a_cursor = || invalid_cursor("this is not a cursor that a page gave");
        if value.is_empty() || value.len() > Self::MAX_LEN {
            return Err(not_a_cursor());
        }
        let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| not_a_cursor())?;
        if bytes.first() != Some(&Self::VERSION) {
            return Err(not_a_cursor());
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// A cursor for a key of the given `kind`, holding `payload`, at most
    /// [`MAX_PAYLOAD`](Self::MAX_PAYLOAD) bytes. Each [`CursorKey`] has a
    /// kind of its own (`TimeAndId` is 1), so that a list refuses the
    /// cursors of a list in another order.
    pub fn encode(kind: u8, payload: &[u8]) -> Self {
        debug_assert!(
            payload.len() <= Self::MAX_PAYLOAD,
            "a cursor this long would be refused when it came back"
        );
        let mut bytes = Vec::with_capacity(payload.len() + 2);
        bytes.extend([Self::VERSION, kind]);
        bytes.extend_from_slice(payload);
        Self(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// What a key of the given `kind` put in the cursor. Fails with
    /// `page.invalid_cursor` if it holds a key of another kind.
    pub fn payload(&self, kind: u8) -> Result<Vec<u8>, AppError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(&self.0)
            .map_err(|_| invalid_cursor("this is not a cursor that a page gave"))?;
        match bytes.as_slice() {
            [Self::VERSION, found, payload @ ..] if *found == kind => Ok(payload.to_vec()),
            _ => Err(invalid_cursor(
                "this cursor belongs to a list in another order",
            )),
        }
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A position in a list's order, which a [`Cursor`] can carry. Every item
/// of a list has a different one, so that a cursor names a single place.
///
/// Most lists use [`TimeAndId`]. A list in another order needs a key of its
/// own, with a kind that no other key uses, and an index in that order:
///
/// ```
/// use kernel::{AppError, Cursor, CursorKey};
/// use uuid::Uuid;
///
/// /// Orders by total, then by id.
/// #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
/// struct TotalAndId {
///     total_cents: i64,
///     id: Uuid,
/// }
///
/// impl CursorKey for TotalAndId {
///     fn to_cursor(&self) -> Cursor {
///         let mut payload = self.total_cents.to_be_bytes().to_vec();
///         payload.extend_from_slice(self.id.as_bytes());
///         Cursor::encode(2, &payload)
///     }
///
///     fn from_cursor(cursor: &Cursor) -> Result<Self, AppError> {
///         let invalid = || AppError::validation("page.invalid_cursor", "not a cursor of this list");
///         let payload = cursor.payload(2)?;
///         let (total, id) = payload.split_first_chunk::<8>().ok_or_else(invalid)?;
///         Ok(Self {
///             total_cents: i64::from_be_bytes(*total),
///             id: Uuid::from_slice(id).map_err(|_| invalid())?,
///         })
///     }
/// }
///
/// let key = TotalAndId { total_cents: 4_200, id: Uuid::now_v7() };
/// assert_eq!(TotalAndId::from_cursor(&key.to_cursor())?, key);
/// # Ok::<(), AppError>(())
/// ```
pub trait CursorKey: Sized {
    fn to_cursor(&self) -> Cursor;

    /// Fails with `page.invalid_cursor` if the cursor holds another kind of key.
    fn from_cursor(cursor: &Cursor) -> Result<Self, AppError>;
}

/// The order of most lists: newest first, by when each item was created,
/// and by id when two were created at the same moment.
///
/// It sorts as Postgres sorts `ORDER BY created_at DESC, id DESC`, so the
/// in-memory adapters and the Postgres ones list in the same order: the
/// lesser of two keys is the newer, and comes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TimeAndId {
    pub time: Timestamp,
    pub id: Uuid,
}

impl TimeAndId {
    const KIND: u8 = 1;

    pub fn new(time: Timestamp, id: impl Into<Uuid>) -> Self {
        Self {
            time,
            id: id.into(),
        }
    }
}

impl Ord for TimeAndId {
    fn cmp(&self, other: &Self) -> Ordering {
        (other.time, other.id).cmp(&(self.time, self.id))
    }
}

impl PartialOrd for TimeAndId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl CursorKey for TimeAndId {
    fn to_cursor(&self) -> Cursor {
        let mut payload = Vec::with_capacity(28);
        payload.extend(self.time.timestamp().to_be_bytes());
        payload.extend(self.time.timestamp_subsec_nanos().to_be_bytes());
        payload.extend(self.id.as_bytes());
        Cursor::encode(Self::KIND, &payload)
    }

    fn from_cursor(cursor: &Cursor) -> Result<Self, AppError> {
        let payload = cursor.payload(Self::KIND)?;
        let not_this_kind = || invalid_cursor("this cursor belongs to a list in another order");
        let (seconds, rest) = payload.split_first_chunk::<8>().ok_or_else(not_this_kind)?;
        let (nanos, id) = rest.split_first_chunk::<4>().ok_or_else(not_this_kind)?;
        let id = Uuid::from_slice(id).map_err(|_| not_this_kind())?;
        let time =
            Timestamp::from_timestamp(i64::from_be_bytes(*seconds), u32::from_be_bytes(*nanos))
                .ok_or_else(not_this_kind)?;
        Ok(Self { time, id })
    }
}

fn invalid_limit() -> AppError {
    AppError::validation(
        "page.invalid_limit",
        format!("a page holds from 1 to {} items", PageRequest::MAX_LIMIT),
    )
}

fn invalid_cursor(message: &str) -> AppError {
    AppError::validation("page.invalid_cursor", message)
}

#[cfg(test)]
mod tests {
    use crate::TimeDelta;

    use super::*;

    /// Twelve keys, one a second and two at the newest moment, in the
    /// list's order: newest first.
    fn keys() -> Vec<TimeAndId> {
        // Not a whole microsecond, so that a cursor that kept less would show.
        let start = Timestamp::from_timestamp(1_800_000_000, 123_456_789).unwrap();
        let mut keys: Vec<TimeAndId> = (0..11u8)
            .map(|n| {
                let time = start + TimeDelta::seconds(i64::from(n));
                TimeAndId::new(time, Uuid::from_u128(u128::from(100 - n)))
            })
            .collect();
        let newest = keys[10].time;
        keys.push(TimeAndId::new(newest, Uuid::from_u128(200)));
        keys.sort();
        keys
    }

    #[test]
    fn lists_newest_first_then_by_id() {
        let keys = keys();

        assert!(keys.windows(2).all(|pair| pair[0].time >= pair[1].time));
        assert_eq!(keys[0].time, keys[1].time, "a tie at the newest moment");
        assert!(
            keys[0].id > keys[1].id,
            "broken as Postgres breaks it: id DESC"
        );
    }

    fn read(request: &PageRequest, items: &[TimeAndId]) -> Page<TimeAndId> {
        request.read(items.iter().copied(), |key| *key).unwrap()
    }

    /// Reads `request` from each of `lists`, and merges the pages.
    fn merged(request: &PageRequest, lists: &[Vec<TimeAndId>]) -> Page<TimeAndId> {
        request.merge(lists.iter().map(|list| read(request, list)), |key| *key)
    }

    #[test]
    fn walks_merged_lists_forward_and_back_without_gaps_or_repeats() {
        let keys = keys();
        let by_turns: Vec<Vec<TimeAndId>> = (0..3)
            .map(|first| keys.iter().copied().skip(first).step_by(3).collect())
            .collect();
        let (newer, older) = keys.split_at(9);
        let apart = vec![newer.to_vec(), Vec::new(), older.to_vec()];

        for lists in [by_turns, apart] {
            for limit in 1..=5u32 {
                let mut forward = Vec::new();
                let mut request = PageRequest::first(limit).unwrap();
                loop {
                    let page = merged(&request, &lists);
                    assert!(page.items().len() <= limit as usize);
                    forward.extend_from_slice(page.items());
                    match page.next_cursor() {
                        Some(next) => request = PageRequest::after(next.clone(), limit).unwrap(),
                        None => break,
                    }
                }
                assert_eq!(forward, keys, "forward, {limit} a page, from {lists:?}");

                let mut backward = Vec::new();
                let mut request = PageRequest::last(limit).unwrap();
                loop {
                    let page = merged(&request, &lists);
                    assert!(page.items().len() <= limit as usize);
                    backward.splice(0..0, page.items().iter().copied());
                    match page.previous_cursor() {
                        Some(previous) => {
                            request = PageRequest::before(previous.clone(), limit).unwrap();
                        }
                        None => break,
                    }
                }
                assert_eq!(backward, keys, "back, {limit} a page, from {lists:?}");
            }
        }
    }

    #[test]
    fn a_merged_page_has_more_when_any_list_has() {
        let keys = keys();
        let lists = [keys[..5].to_vec(), Vec::new()];

        let first = merged(&PageRequest::first(4).unwrap(), &lists);
        assert_eq!(first.items(), &keys[..4]);
        assert!(first.has_next(), "the first list has a fifth");
        assert!(!first.has_previous());

        let last = merged(&PageRequest::last(4).unwrap(), &lists);
        assert_eq!(last.items(), &keys[1..5]);
        assert!(last.has_previous(), "the first list has one before");
        assert!(!last.has_next());

        let none = PageRequest::first(4)
            .unwrap()
            .merge(Vec::<Page<TimeAndId>>::new(), |key| *key);
        assert_eq!(none, Page::empty());
    }

    #[test]
    fn fills_in_defaults() {
        let page = PageRequest::new(None, None, None).unwrap();

        assert_eq!(page, PageRequest::default());
        assert_eq!(page.limit(), PageRequest::DEFAULT_LIMIT);
        assert_eq!(page.direction(), Direction::Forward);
        assert_eq!(page.cursor(), None);
    }

    #[test]
    fn rejects_limits_out_of_range() {
        for limit in ["0", "101", "-1", "4294967296", "ten", ""] {
            let err = PageRequest::new(Some(limit), None, None).unwrap_err();
            assert_eq!(err.code(), "page.invalid_limit", "{limit:?}");
        }
        assert_eq!(
            PageRequest::new(Some("100"), None, None).unwrap().limit(),
            100
        );
        for limit in [-1, 0, 101] {
            let err = PageRequest::connection(Some(limit), None, None, None).unwrap_err();
            assert_eq!(err.code(), "page.invalid_limit", "{limit}");
        }
    }

    #[test]
    fn walks_a_list_forward_and_back_without_gaps_or_repeats() {
        let keys = keys();
        let mut forward = Vec::new();
        let mut request = PageRequest::first(5).unwrap();
        loop {
            let page = read(&request, &keys);
            assert!(page.items().len() <= 5);
            forward.extend_from_slice(page.items());
            match page.next_cursor() {
                Some(next) => request = PageRequest::after(next.clone(), 5).unwrap(),
                None => break,
            }
        }
        assert_eq!(forward, keys, "every key once, in order: ties by id");

        let mut backward = Vec::new();
        let mut request = PageRequest::last(5).unwrap();
        loop {
            let page = read(&request, &keys);
            backward.splice(0..0, page.items().iter().copied());
            match page.previous_cursor() {
                Some(previous) => request = PageRequest::before(previous.clone(), 5).unwrap(),
                None => break,
            }
        }
        assert_eq!(backward, keys);
    }

    #[test]
    fn a_page_says_what_lies_on_either_side() {
        let keys = keys();

        let first = read(&PageRequest::first(5).unwrap(), &keys);
        assert!(first.has_next() && !first.has_previous());
        assert_eq!(first.previous_cursor(), None);

        let middle = read(
            &PageRequest::after(first.next_cursor().unwrap().clone(), 5).unwrap(),
            &keys,
        );
        assert_eq!(middle.items(), &keys[5..10]);
        assert!(middle.has_next() && middle.has_previous());

        let back = read(
            &PageRequest::before(middle.previous_cursor().unwrap().clone(), 5).unwrap(),
            &keys,
        );
        assert_eq!(back.items(), first.items(), "back to where it started");
        assert!(back.has_next() && !back.has_previous());

        let last = read(&PageRequest::last(5).unwrap(), &keys);
        assert_eq!(last.items(), &keys[7..]);
        assert!(!last.has_next() && last.has_previous());
        assert_eq!(last.next_cursor(), None);
    }

    #[test]
    fn rows_added_before_a_cursor_do_not_move_the_next_page() {
        let mut keys = keys();
        let first = read(&PageRequest::first(3).unwrap(), &keys);
        let next = PageRequest::after(first.next_cursor().unwrap().clone(), 3).unwrap();
        let expected = read(&next, &keys);

        let newer = keys[0].time + TimeDelta::days(1);
        keys.insert(0, TimeAndId::new(newer, Uuid::from_u128(1)));
        keys.remove(2);

        assert_eq!(read(&next, &keys), expected);
    }

    #[test]
    fn an_empty_list_has_one_empty_page() {
        let page = read(&PageRequest::default(), &[]);

        assert_eq!(page, Page::empty());
        assert!(page.items().is_empty());
        assert!(!page.has_next() && !page.has_previous());
        assert_eq!((page.next_cursor(), page.previous_cursor()), (None, None));
    }

    #[test]
    fn cursors_hold_their_key_to_the_nanosecond() {
        for key in keys() {
            let cursor = key.to_cursor();
            let parsed = Cursor::parse(cursor.as_str()).unwrap();

            assert_eq!(TimeAndId::from_cursor(&parsed).unwrap(), key);
            assert!(
                cursor
                    .as_str()
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)),
                "safe in a URL as it is: {cursor}"
            );
        }
    }

    #[test]
    fn a_cursor_holds_its_time_as_it_always_has() {
        // Clients keep cursors between requests, so a new time type writes
        // and reads these bytes: the seconds since 1970, rounded down, then
        // the nanoseconds within the second, from 0 to 999,999,999 (#114).
        for (key, pinned) in [
            (
                TimeAndId::new(
                    Timestamp::from_timestamp(1_800_000_000, 123_456_789).unwrap(),
                    Uuid::from_u128(1),
                ),
                "AQEAAAAAa0nSAAdbzRUAAAAAAAAAAAAAAAAAAAAB",
            ),
            (
                // 1.5 s before 1970: -2 seconds, and 500,000,000 nanoseconds.
                TimeAndId::new(
                    Timestamp::UNIX_EPOCH - TimeDelta::milliseconds(1500),
                    Uuid::from_u128(2),
                ),
                "AQH__________h3NZQAAAAAAAAAAAAAAAAAAAAAC",
            ),
        ] {
            assert_eq!(key.to_cursor().as_str(), pinned);
            let parsed = Cursor::parse(pinned).unwrap();
            assert_eq!(TimeAndId::from_cursor(&parsed).unwrap(), key, "{pinned}");
        }
    }

    #[test]
    fn a_cursor_that_no_page_gave_is_refused() {
        let wrong_version = URL_SAFE_NO_PAD.encode([2, 1, 0, 0]);
        let too_long = "A".repeat(200);
        for value in [
            "",
            "not base64!",
            "%2F",
            wrong_version.as_str(),
            too_long.as_str(),
        ] {
            let err = Cursor::parse(value).unwrap_err();
            assert_eq!(err.code(), "page.invalid_cursor", "{value:?}");
        }

        let other_kind = Cursor::encode(9, &[0; 28]);
        let cut_short = Cursor::encode(TimeAndId::KIND, &[0; 5]);
        for cursor in [other_kind, cut_short] {
            let request = PageRequest::after(cursor, 5).unwrap();
            let err = request.position::<TimeAndId>().unwrap_err();
            assert_eq!(err.code(), "page.invalid_cursor");
        }
    }

    #[test]
    fn rest_and_graphql_ask_for_one_direction_at_a_time() {
        let cursor = keys()[3].to_cursor();
        let cursor = cursor.as_str();

        let next = PageRequest::new(Some("5"), Some(cursor), None).unwrap();
        assert_eq!(next.direction(), Direction::Forward);
        let previous = PageRequest::new(None, None, Some(cursor)).unwrap();
        assert_eq!(previous.direction(), Direction::Backward);
        let last = PageRequest::connection(None, None, Some(5), None).unwrap();
        assert_eq!(
            (last.direction(), last.cursor()),
            (Direction::Backward, None)
        );

        let both = PageRequest::new(None, Some(cursor), Some(cursor)).unwrap_err();
        assert_eq!(both.code(), "page.invalid_cursor");
        for (first, after, last, before) in [
            (Some(5), None, Some(5), None),
            (Some(5), None, None, Some(cursor)),
            (None, Some(cursor), Some(5), None),
        ] {
            let err = PageRequest::connection(first, after, last, before).unwrap_err();
            assert_eq!(err.code(), "page.invalid_cursor");
        }
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        /// What a client could send as a cursor: text in the cursors'
        /// alphabet, up to past the longest accepted, or any characters.
        fn cursor_text() -> impl Strategy<Value = String> {
            prop_oneof![
                proptest::string::string_regex("[A-Za-z0-9_-]{0,140}").unwrap(),
                prop::collection::vec(any::<char>(), 0..140).prop_map(String::from_iter),
            ]
        }

        /// What a client could send as a limit: mostly what numbers are
        /// written with.
        fn limit_text() -> impl Strategy<Value = String> {
            let written_with = prop::sample::select(&['0', '1', '9', '+', '-', ' ', '.', 'e'][..]);
            prop::collection::vec(prop_oneof![3 => written_with, 1 => any::<char>()], 0..12)
                .prop_map(String::from_iter)
        }

        proptest! {
            #[test]
            fn any_text_reads_as_a_cursor_or_fails_as_an_invalid_cursor(text in cursor_text()) {
                match Cursor::parse(&text) {
                    Ok(cursor) => {
                        prop_assert!(text.len() <= Cursor::MAX_LEN);
                        prop_assert_eq!(Cursor::parse(cursor.as_str()).unwrap(), cursor);
                    }
                    Err(err) => prop_assert_eq!(err.code(), "page.invalid_cursor"),
                }
            }

            #[test]
            fn every_cursor_that_a_key_writes_reads_back_for_that_kind_alone(
                kind in any::<u8>(),
                payload in prop::collection::vec(any::<u8>(), 0..=Cursor::MAX_PAYLOAD),
            ) {
                let written = Cursor::encode(kind, &payload);

                let read = Cursor::parse(written.as_str()).unwrap();

                prop_assert_eq!(&read, &written);
                prop_assert_eq!(read.payload(kind).unwrap(), payload);
                let other_kind = read.payload(kind.wrapping_add(1)).unwrap_err();
                prop_assert_eq!(other_kind.code(), "page.invalid_cursor");
            }

            #[test]
            fn every_time_and_id_reads_back_from_its_cursor(
                seconds in Timestamp::MIN.timestamp()..=Timestamp::MAX.timestamp(),
                nanos in 0..1_000_000_000_u32,
                id in any::<u128>(),
            ) {
                let time = Timestamp::from_timestamp(seconds, nanos).unwrap();
                let key = TimeAndId::new(time, Uuid::from_u128(id));

                let cursor = Cursor::parse(key.to_cursor().as_str()).unwrap();

                prop_assert_eq!(TimeAndId::from_cursor(&cursor).unwrap(), key);
            }

            #[test]
            fn a_limit_is_a_whole_number_from_1_to_100(
                number in prop_oneof![-5_i64..=105, any::<i64>()],
                text in limit_text(),
            ) {
                let request = PageRequest::new(Some(&number.to_string()), None, None);
                if (1..=i64::from(PageRequest::MAX_LIMIT)).contains(&number) {
                    prop_assert_eq!(i64::from(request.unwrap().limit()), number);
                } else {
                    prop_assert_eq!(request.unwrap_err().code(), "page.invalid_limit");
                }

                match PageRequest::new(Some(&text), None, None) {
                    Ok(request) => {
                        prop_assert!((1..=PageRequest::MAX_LIMIT).contains(&request.limit()));
                    }
                    Err(err) => prop_assert_eq!(err.code(), "page.invalid_limit"),
                }
            }
        }
    }
}
