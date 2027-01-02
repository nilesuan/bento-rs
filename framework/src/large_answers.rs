//! What large answers take of the server's memory (ADR 0154).
//!
//! An answer is put together whole, and hyper keeps it until its client has
//! taken it, however large it is. A GraphQL query may ask for a field of each
//! item of a page under a thousand names, so one request of 60 KB took 1.5
//! GiB. So what the answer to each operation takes is counted while it is put
//! together, and past [`MAX_ANSWER`] for a request, the operation fails. And
//! whatever an answer takes past [`SMALL`] needs [`Room`] that all share: while
//! GraphQL puts it together, and then, over REST too, from when it is JSON until
//! its client has taken it.

use std::{
    collections::HashMap,
    io,
    iter::Sum,
    mem,
    pin::Pin,
    slice,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use async_graphql::{
    BatchRequest, BatchResponse, Error, ErrorExtensions, Name, PathSegment, Pos, Positioned,
    QueryPathSegment, ServerError, ServerResult, ValidationResult, Value, Variables,
    async_trait::async_trait,
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextParseQuery, NextRequest, NextResolve,
        NextValidation, ResolveInfo,
    },
    parser::types::{ExecutableDocument, Field, OperationType, Selection, SelectionSet},
};
use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use http_body::{Frame, SizeHint};
use kernel::AppError;
use serde::Serialize;
use web::{ApiError, CurrentActor, Unlogged, Who, graphql_error, problem, retry_after_secs};

use crate::{
    graphql_telemetry::operation_of,
    rate_limits::{GRAPHQL_RESPONSE, LOG_EVERY, LastLogged},
};

/// The most room that answers have at once, in each of the two [`Rooms`]. One
/// may take more if it is the only one: a project's own route may send such.
const MOST_HELD: usize = 32 * 1024 * 1024;

/// One caller's take that divided by this at most, so that no caller can keep
/// all the others out.
const SHARE: usize = 4;

/// What an answer takes without room: each connection has as much for the one
/// that it is about to send.
const SMALL: usize = 64 * 1024;

/// The most that the answers to one GraphQL request, all those to a batch
/// together, take while they are put together: [`PER_VALUE`] for each value,
/// its name and its text, and [`UNDER_WAY`] for each that is not done. That is
/// some 30,000 values, where a page of 100 items with ten fields each has
/// 1,000. Raise it when a real client needs more.
pub const MAX_ANSWER: usize = 8 * 1024 * 1024;

/// What a mutation finds room for before it runs, so that GraphQL never leaves
/// out a small answer to it: that may say what no query says again, such as a
/// new secret. A new session, with all its fields, takes a quarter of this.
const AHEAD: usize = 16 * 1024;

/// What an operation finds room for beside that, for what the fields of each
/// of its mutations hold, before the first runs. So it never makes only some
/// of its changes, if they hold no more. It is no less than [`UNDER_WAY`],
/// which the last one takes of it when it begins.
const EACH: usize = 4 * 1024;

/// By how much the room of an operation grows: not each value looks for more.
const STEP: usize = 4 * 1024;

/// What async-graphql keeps of a value beside its name and its text, about and
/// at most: its place in an object that has just made room for as many again.
const PER_VALUE: usize = 256;

/// What async-graphql keeps, about, of a value that is not done, such as one
/// whose resolver waits for the database.
const UNDER_WAY: usize = 3 * 1024;

/// What a step of an error's path takes beside its name.
const PER_SEGMENT: usize = 32;

/// The most errors that async-graphql's checks report to one operation: they
/// find one in each field that does not exist, so a request of 20 KB got
/// 9,800, in 0.9 MB. graphql-js stops at 100 too.
pub const MAX_ERRORS: usize = 100;

/// The code of an answer that finds none in the whole server.
const AT_CAPACITY: &str = "request.at_capacity";

/// How long a caller whose answer found no room is asked to wait.
const WAIT: Duration = Duration::from_secs(5);

/// The room that large answers have. Those that wait for their clients have
/// theirs apart from those that are being put together: else a few callers who
/// take none of their answers would keep everyone from asking.
#[derive(Clone)]
pub struct LargeAnswers {
    /// For what GraphQL puts together.
    under_way: Arc<Rooms>,
    /// For JSON.
    unread: Arc<Rooms>,
}

impl Default for LargeAnswers {
    fn default() -> Self {
        Self {
            under_way: Rooms::of("that GraphQL puts together"),
            unread: Rooms::of("that wait for their clients"),
        }
    }
}

impl LargeAnswers {
    /// Has each of `operations`, one request of `who`'s, count what its answer
    /// takes. They have their room for as long as this is kept, which is until
    /// they are JSON. If there is not enough for their mutations, none of them
    /// is to run.
    pub fn measure(
        &self,
        who: Who,
        operations: &mut BatchRequest,
    ) -> Result<Vec<AnswerSize>, Refused> {
        let room = Arc::new(Mutex::new(self.under_way.room(who)));
        let measured = operations.iter_mut().map(|operation| {
            let size = AnswerSize::of(operation, room.clone())?;
            operation.data.insert(size.clone());
            Ok(size)
        });
        let measured: Result<_, _> = measured.collect();
        measured.inspect_err(|refused| self.under_way.log(*refused))
    }

    /// The response to a request of `who`'s: `answer` as JSON, which has room
    /// until its client has taken it. If there is none, it is not even
    /// written. But where one of its `operations` ran a mutation, only the
    /// others are left out, if there is room for that one's then.
    pub fn respond(
        &self,
        who: Who,
        mut answer: BatchResponse,
        operations: &[AnswerSize],
    ) -> Response {
        let mut room = self.unread.room(who);
        let mut length = json_length(&answer);
        if let Err(refused) = room.resize(length) {
            self.unread.log(refused);
            if !operations.iter().any(AnswerSize::has_mutated) {
                return refused.response();
            }
            if let Err(refused) = leave_out_others(&mut answer, length, operations, &mut room) {
                return refused.response_once_saved();
            }
            length = json_length(&answer);
        }
        let mut json = Vec::with_capacity(length);
        write_json(&answer, &mut json);
        debug_assert_eq!(json.len(), length, "it takes the memory that it needs");
        let body = Body::from(Bytes::from_owner(Held { json, _room: room }));
        let content_type = [(header::CONTENT_TYPE, GRAPHQL_RESPONSE)];
        let mut response = (content_type, body).into_response();
        // Those that resolvers set.
        response.headers_mut().extend(answer.http_headers());
        response
    }
}

/// Leaves out what those `operations` answer that ran no mutation, the largest
/// first, until `room` is large enough for the rest of `answer`, whose JSON
/// has `length` bytes. What each gets in its place is short, and needs none.
fn leave_out_others(
    answer: &mut BatchResponse,
    mut length: usize,
    operations: &[AnswerSize],
    room: &mut Room,
) -> Result<(), Refused> {
    let mut others: Vec<_> = each_answer(answer)
        .iter_mut()
        .zip(operations)
        .filter(|(_, operation)| !operation.has_mutated())
        .map(|(answer, _)| (json_length(answer), answer))
        .collect();
    others.sort_by_key(|(length, _)| *length);
    while let Err(refused) = room.resize(length) {
        let (its_length, largest) = others.pop().ok_or(refused)?;
        *largest = async_graphql::Response::from_errors(vec![of_the_operation(refused)]);
        length -= its_length;
    }
    Ok(())
}

/// What each operation of a request answers, in their order.
pub fn each_answer(answer: &mut BatchResponse) -> &mut [async_graphql::Response] {
    match answer {
        BatchResponse::Single(answer) => slice::from_mut(answer),
        BatchResponse::Batch(answers) => answers,
    }
}

/// One answer, or those to a batch.
fn write_json(answer: &impl Serialize, to: impl io::Write) {
    serde_json::to_writer(to, answer).expect("its keys are text, and its writer takes all of it");
}

fn json_length(answer: &impl Serialize) -> usize {
    let mut length = Length(0);
    write_json(answer, &mut length);
    length.0
}

/// Counts what is written to it.
struct Length(usize);

impl io::Write for Length {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The room that some answers share, [`MOST_HELD`].
struct Rooms {
    /// Which answers they are, in the log.
    which: &'static str,
    taken: Mutex<Taken>,
    /// When a refusal was last logged, by its reason: a caller past their
    /// share does not hide that all the room is taken.
    over_share: LastLogged,
    no_room: LastLogged,
}

impl Rooms {
    fn of(which: &'static str) -> Arc<Self> {
        Arc::new(Self {
            which,
            taken: Mutex::default(),
            over_share: LastLogged::default(),
            no_room: LastLogged::default(),
        })
    }

    fn taken(&self) -> MutexGuard<'_, Taken> {
        lock(&self.taken)
    }

    /// Room for an answer of `who`'s, of no size yet.
    fn room(self: &Arc<Self>, who: Who) -> Room {
        Room {
            of: self.clone(),
            who,
            bytes: 0,
        }
    }

    /// `who` has `to` in place of `from`, if there is as much. It may always be
    /// less: only one that has no others beside it is ever over a limit.
    fn change(&self, who: Who, from: usize, to: usize) -> Result<(), Refused> {
        let mut taken = self.taken();
        let own = taken.by_caller.get(&who).copied().unwrap_or(0);
        let [own, all] = [own, taken.all].map(|taken| taken - from + to);
        // It is more than `to` only if there are others.
        let is_over = |takes: usize, most: usize| takes > most && takes > to;

        if is_over(own, MOST_HELD / SHARE) {
            return Err(Refused::OverShare(own));
        }
        if is_over(all, MOST_HELD) {
            return Err(Refused::NoRoom(all));
        }
        taken.change(who, from, to);
        Ok(())
    }

    /// Logs that an answer is `refused`.
    fn log(&self, refused: Refused) {
        let (logged, whose, takes, of) = match refused {
            // That is its caller's mistake, and says nothing of the server.
            Refused::TooLarge => return,
            Refused::OverShare(takes) => {
                (&self.over_share, "its caller's", takes, MOST_HELD / SHARE)
            }
            Refused::NoRoom(takes) => (&self.no_room, "all", takes, MOST_HELD),
        };
        if logged.is_due(Instant::now()) {
            tracing::warn!(
                "an answer was refused, since it found no room: with it, {whose} large answers \
                 {} would take {takes} bytes at once, of {of}; others that are refused for that \
                 in the next {LOG_EVERY:?} are not logged",
                self.which
            );
        }
    }
}

/// In bytes.
#[derive(Default)]
struct Taken {
    all: usize,
    /// By each caller who has some.
    by_caller: HashMap<Who, usize>,
}

impl Taken {
    /// `who` has `to` in place of `from`.
    fn change(&mut self, who: Who, from: usize, to: usize) {
        self.all = self.all - from + to;
        let own = self.by_caller.entry(who).or_default();
        *own = *own - from + to;
        if *own == 0 {
            self.by_caller.remove(&who);
        }
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Those to its request would take more than [`MAX_ANSWER`].
    TooLarge,
    /// With its caller's others, it would take so many bytes: more than one
    /// caller's may.
    OverShare(usize),
    /// With all others, it would take so many: more than there are.
    NoRoom(usize),
}

impl Refused {
    fn why(self) -> String {
        match self {
            Self::TooLarge => format!(
                "the answers to a request may take up to {} MiB, counting {PER_VALUE} bytes for \
                 each value beside its name and its text",
                MAX_ANSWER / 1024 / 1024
            ),
            Self::OverShare(_) => {
                "you have as many large answers under way as one caller may".into()
            }
            Self::NoRoom(_) => "this server has as many large answers under way as it may".into(),
        }
    }

    /// `why`, and what to do about it, for a request that wrote nothing.
    fn message(self) -> String {
        let advice = match self {
            Self::TooLarge => "ask for fewer operations or fields, or shorter pages, at once",
            Self::OverShare(_) => "read them first, or ask for less at once",
            Self::NoRoom(_) => "try again in a moment, or ask for less at once",
        };
        format!("{}: {advice}", self.why())
    }

    /// The stable code. Once shipped, it never changes.
    const fn code(self) -> &'static str {
        match self {
            Self::TooLarge => "graphql.answer_too_large",
            Self::OverShare(_) => "request.too_many_large_answers",
            Self::NoRoom(_) => AT_CAPACITY,
        }
    }

    /// It as a use case would say it, for a request that wrote nothing. No
    /// `ErrorKind` is that there is no room: use cases never fail so.
    fn app_error(self) -> Option<AppError> {
        let (code, message) = (self.code(), self.message());
        match self {
            Self::TooLarge => Some(AppError::too_large(code, message)),
            Self::OverShare(_) => Some(AppError::too_many_requests(code, message, WAIT)),
            Self::NoRoom(_) => None,
        }
    }

    /// The error of an operation, or of a field of it, that wrote nothing.
    fn error(self) -> Error {
        if let Some(error) = self.app_error() {
            return graphql_error(error);
        }
        Error::new(self.message()).extend_with(|_, more| {
            more.set("code", "SERVICE_UNAVAILABLE");
            more.set("reason", self.code());
            more.set("retryAfter", retry_after_secs(WAIT));
        })
    }

    /// The error of a mutation that did not run, after another that did: who
    /// sends its operation again may make that change twice.
    fn error_after_another(self) -> Error {
        let mut error = self.error();
        error.message = format!(
            "this mutation did not run, but one before it may have written something: {}",
            self.why()
        );
        if let Some(more) = &mut error.extensions {
            more.unset("retryAfter");
        }
        error
    }

    /// The error of a mutation that ran. Its codes are its own, so that no
    /// client takes it for one that wrote nothing, and sends it again.
    fn error_once_saved(self) -> Error {
        let message = format!(
            "this mutation ran, and what it wrote is saved, but its answer is left out: {}",
            self.why()
        );
        Error::new(message).extend_with(|_, more| {
            more.set("code", "ANSWER_LEFT_OUT");
            more.set("reason", "graphql.answer_left_out");
            more.set("cause", self.code());
        })
    }

    /// The answer to a request that wrote nothing, in place of the one that
    /// found no room.
    pub fn response(self) -> Response {
        if let Some(error) = self.app_error() {
            return ApiError(error).into_response();
        }
        let mut response = at_capacity(&self.message());
        let wait = HeaderValue::from(retry_after_secs(WAIT));
        response.headers_mut().insert(header::RETRY_AFTER, wait);
        response
    }

    /// The one to a request that may have written something. A 4xx would say
    /// that it did not, and `Retry-After` that it may be sent again.
    fn response_once_saved(self) -> Response {
        at_capacity(&format!(
            "{}, so there is no room for this one; what the request wrote may have been saved",
            self.why()
        ))
    }
}

fn at_capacity(message: &str) -> Response {
    let mut response = problem(StatusCode::SERVICE_UNAVAILABLE, AT_CAPACITY, message);
    // `Rooms::log` has said why.
    response.extensions_mut().insert(Unlogged);
    response
}

/// Middleware: gives each answer that is not small its room, until its client
/// has taken it, or refuses it for want of room. It needs the caller, which
/// `auth::resolve_actor` puts in the request.
pub async fn hold_large_answers(
    State(answers): State<LargeAnswers>,
    CurrentActor(caller): CurrentActor,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let (head, body) = next.run(request).await.into_parts();
    // The answer to a `HEAD` has no body, once axum has seen its size.
    if method == Method::HEAD {
        return Response::from_parts(head, body);
    }
    match answers.unread.room(Who::is(&caller)).hold(body) {
        Ok(body) => Response::from_parts(head, body),
        Err(refused) => {
            answers.unread.log(refused);
            if method.is_safe() {
                refused.response()
            } else {
                refused.response_once_saved()
            }
        }
    }
}

/// Room for an answer, or for those to a request, for as long as this is kept.
struct Room {
    of: Arc<Rooms>,
    who: Who,
    /// What it is for: it takes what that has past [`SMALL`].
    bytes: usize,
}

impl Room {
    fn takes(bytes: usize) -> usize {
        bytes.saturating_sub(SMALL)
    }

    /// Makes this large enough for `bytes`, if there is as much room.
    fn resize(&mut self, bytes: usize) -> Result<(), Refused> {
        let [has, needs] = [self.bytes, bytes].map(Self::takes);
        if needs != has {
            self.of.change(self.who, has, needs)?;
        }
        self.bytes = bytes;
        Ok(())
    }

    /// `body`, with this as the room for what it has in memory, until its
    /// client has taken that.
    fn hold(mut self, mut body: Body) -> Result<Body, Refused> {
        let size = body.size_hint().exact();
        if size.is_none_or(|size| size <= SMALL as u64) {
            return Ok(body);
        }
        // What is in memory comes at once, and in one piece.
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Some(first)) = Pin::new(&mut body).poll_frame(&mut cx) else {
            return Ok(body);
        };
        let first = match first.map(Frame::into_data) {
            Ok(Ok(piece)) if piece.is_unique() => {
                self.resize(piece.len())?;
                let json = exactly(piece);
                Ok(Frame::data(Bytes::from_owner(Held { json, _room: self })))
            }
            // What is kept elsewhere too, as a document that is written once
            // is, takes no memory of its own here. And GraphQL's JSON has its
            // room: what has an owner, as that does, is never unique.
            Ok(Ok(shared)) => Ok(Frame::data(shared)),
            Ok(Err(trailers)) => Ok(trailers),
            Err(error) => Err(error),
        };
        Ok(Body::new(Begun {
            first: Some(first),
            rest: body,
        }))
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let has = Self::takes(self.bytes);
        if has > 0 {
            self.of.taken().change(self.who, has, 0);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `piece`, in no more memory than it needs: what it was written to may have
/// made room for as much again.
fn exactly(piece: Bytes) -> Vec<u8> {
    let mut piece = Vec::from(piece);
    piece.shrink_to_fit();
    piece
}

/// An answer, with its room: hyper drops the body once it has the last piece,
/// and that once it is written.
struct Held {
    json: Vec<u8>,
    _room: Room,
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.json
    }
}

/// A body whose first piece is here.
struct Begun {
    first: Option<Result<Frame<Bytes>, axum::Error>>,
    rest: Body,
}

impl HttpBody for Begun {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        match self.first.take() {
            Some(first) => Poll::Ready(Some(first)),
            None => Pin::new(&mut self.rest).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        self.first.is_none() && self.rest.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        let first = match &self.first {
            Some(Ok(frame)) => frame.data_ref().map_or(0, |piece| piece.len() as u64),
            _ => 0,
        };
        let rest = self.rest.size_hint();
        let mut both = SizeHint::new();
        both.set_lower(first + rest.lower());
        if let Some(upper) = rest.upper() {
            both.set_upper(first + upper);
        }
        both
    }
}

/// What the answer to a GraphQL operation takes while it is put together. The
/// operation has it in its data, where [`MeasuredAnswers`] finds it.
#[derive(Clone)]
pub struct AnswerSize(Arc<Asked>);

struct Asked {
    size: Mutex<Size>,
    /// What the operation asks for,
    fields: Fields,
    /// and each fragment that it spreads.
    fragments: HashMap<Name, Fields>,
}

struct Size {
    bytes: usize,
    /// The most that it has been, or has room to become.
    most: usize,
    /// How much of `room` it has.
    has: usize,
    /// The room of its request.
    room: Arc<Mutex<Room>>,
    /// Once this is set, no more of the answer is put together.
    refused: Option<Refused>,
    /// Whether one of its mutations has begun.
    has_mutated: bool,
}

impl Size {
    fn grow(&mut self, bytes: usize) -> Result<(), Refused> {
        self.bytes += bytes;
        if self.refused.is_none() && self.bytes > self.most {
            self.look_ahead(0)
                .unwrap_or_else(|refused| self.refuse(refused));
        }
        self.refused.map_or(Ok(()), Err)
    }

    /// Has room for `ahead` more than there is, if there is as much.
    fn look_ahead(&mut self, ahead: usize) -> Result<(), Refused> {
        let most = self.bytes + ahead;
        self.find_room(most)?;
        self.most = most;
        Ok(())
    }

    fn refuse(&mut self, refused: Refused) {
        lock(&self.room).of.log(refused);
        self.refused = Some(refused);
    }

    /// Has room for `bytes` from now on, if there is as much.
    fn find_room(&mut self, bytes: usize) -> Result<(), Refused> {
        let needs = bytes.next_multiple_of(STEP);
        if needs != self.has {
            let mut room = lock(&self.room);
            let of_the_request = room.bytes - self.has + needs;
            if of_the_request > MAX_ANSWER {
                return Err(Refused::TooLarge);
            }
            room.resize(of_the_request)?;
            self.has = needs;
        }
        Ok(())
    }
}

impl AnswerSize {
    /// What the answer to `operation` takes before that runs, in `room`. If it
    /// has mutations, there is room from now on for small answers to all of
    /// them, and for as much as in a request of its own.
    fn of(operation: &mut async_graphql::Request, room: Arc<Mutex<Room>>) -> Result<Self, Refused> {
        let mut size = Size {
            bytes: 0,
            most: 0,
            has: 0,
            room,
            refused: None,
            has_mutated: false,
        };
        let mut fields = Fields::default();
        let mut fragments = HashMap::new();
        if let Some((document, _, operation)) = operation_of(operation) {
            let set = &operation.selection_set.node;
            fields = Fields::of(set, document, &mut fragments);
            if operation.ty == OperationType::Mutation {
                let small = AHEAD + fields.with_all_inside + fields.count * EACH;
                size.look_ahead(small.max(SMALL))?;
            }
        }
        Ok(Self(Arc::new(Asked {
            size: Mutex::new(size),
            fields,
            fragments,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Size> {
        lock(&self.0.size)
    }

    fn grow(&self, bytes: usize) -> Result<(), Refused> {
        self.lock().grow(bytes)
    }

    /// Whether one of its mutations has begun, which may have written
    /// something.
    pub fn has_mutated(&self) -> bool {
        self.lock().has_mutated
    }

    /// What [`Fields::places`] is for `set`.
    fn places_for(&self, set: &SelectionSet) -> usize {
        let places = |selection: &Positioned<Selection>| match &selection.node {
            Selection::Field(field) => place_of(&field.node),
            Selection::InlineFragment(inline) => self.places_for(&inline.node.selection_set.node),
            Selection::FragmentSpread(spread) => {
                let known = self.0.fragments.get(&spread.node.fragment_name.node);
                known.map_or(0, |fields| fields.places)
            }
        };
        set.items.iter().map(places).sum()
    }

    /// Counts a value that is not done, with the `places` of its fields: those
    /// that are done wait in it for the others. There is room for `ahead` more
    /// from then on.
    fn under_way(&self, places: usize, ahead: usize) -> Result<UnderWay<'_>, Refused> {
        let bytes = UNDER_WAY + places;
        let value = UnderWay { size: self, bytes };
        let mut size = self.lock();
        let found = size.grow(bytes + ahead);
        size.bytes -= ahead;
        drop(size);
        found.map(|()| value)
    }
}

/// A value that is not done, unless it is dropped before.
struct UnderWay<'a> {
    size: &'a AnswerSize,
    bytes: usize,
}

impl UnderWay<'_> {
    /// It takes only `bytes` from now on.
    fn done(mut self, bytes: usize) -> Result<(), Refused> {
        let mut size = self.size.lock();
        size.bytes -= mem::take(&mut self.bytes);
        size.grow(bytes)
    }
}

impl Drop for UnderWay<'_> {
    fn drop(&mut self) {
        if self.bytes > 0 {
            self.size.lock().bytes -= self.bytes;
        }
    }
}

/// Counts what each operation's answer takes in its [`AnswerSize`], if it has
/// one. Once that is refused, no more of the answer is put together: each field
/// of `Query` or `Mutation` that is not done gets an error in place of what it
/// has, and one that has not begun does not run.
pub struct MeasuredAnswers;

impl ExtensionFactory for MeasuredAnswers {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Measured::default())
    }
}

/// The extension that async-graphql makes for each operation.
#[derive(Default)]
struct Measured {
    /// From when the query is parsed.
    size: OnceLock<AnswerSize>,
}

#[async_trait]
impl Extension for Measured {
    /// Once an operation is done, or has failed, the others of its batch may
    /// have the room that its answer does not need.
    async fn request(
        &self,
        ctx: &ExtensionContext<'_>,
        next: NextRequest<'_>,
    ) -> async_graphql::Response {
        let answer = next.run(ctx).await;
        if let Some(size) = self.size.get() {
            let takes = contents(&answer.data) + answer.errors.iter().map(failure).sum::<usize>();
            // That is more than was counted only with errors that async-graphql
            // adds beside a `null`, which no hook sees: they are there by now.
            size.lock().find_room(takes).ok();
        }
        answer
    }

    async fn parse_query(
        &self,
        ctx: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        let parsed = next.run(ctx, query, variables).await;
        let Some(size) = ctx.data_opt::<AnswerSize>() else {
            return parsed;
        };
        let size = self.size.get_or_init(|| size.clone());
        let takes = match &parsed {
            // `resolve` sees each of its fields, but not the object that they
            // make up.
            Ok(_) => size.0.fields.places,
            // It quotes the query.
            Err(error) => failure(error),
        };
        match size.grow(takes) {
            Ok(()) => parsed,
            Err(refused) => Err(of_the_operation(refused)),
        }
    }

    async fn validation(
        &self,
        ctx: &ExtensionContext<'_>,
        next: NextValidation<'_>,
    ) -> Result<ValidationResult, Vec<ServerError>> {
        let checked = next.run(ctx).await;
        let Some(size) = self.size.get() else {
            return checked;
        };
        let errors = first_of(match checked {
            Ok(checked) => return Ok(checked),
            Err(errors) => errors,
        });
        Err(match size.grow(errors.iter().map(failure).sum()) {
            Ok(()) => errors,
            Err(refused) => vec![of_the_operation(refused)],
        })
    }

    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        let Some(size) = self.size.get() else {
            return next.run(ctx, info).await;
        };
        let field = info.field;
        let is_of_the_operation = info.path_node.parent.is_none();
        let is_an_item = matches!(info.path_node.segment, QueryPathSegment::Index(_));
        let mutations = ctx.schema_env.registry.mutation_type.as_deref();
        let is_a_mutation = mutations == Some(info.parent_type);

        let of_its_fields = size.places_for(&field.selection_set.node);
        let ahead = if is_a_mutation { AHEAD } else { 0 };
        let under_way = match size.under_way(of_its_fields, ahead) {
            Ok(under_way) => under_way,
            // What it is a part of is dropped.
            Err(_) if !is_of_the_operation => return Ok(Some(Value::Null)),
            // `AnswerSize::of` has found room for the first.
            Err(refused) if is_a_mutation => {
                return Err(of_a_field(refused.error_after_another(), field));
            }
            Err(refused) => return Err(of_a_field(refused.error(), field)),
        };
        if is_a_mutation {
            size.lock().has_mutated = true;
        }
        let resolved = next.run(ctx, info).await;

        let takes = match &resolved {
            Ok(Some(value)) if !field.selection_set.node.items.is_empty() => places(value),
            // Its list counts it.
            Ok(Some(_)) if is_an_item => 0,
            Ok(Some(value)) => contents(value),
            Ok(None) => 0,
            Err(error) => failure(error),
        };
        match under_way.done(takes) {
            Err(refused) if is_of_the_operation && resolved.is_ok() => {
                let error = if is_a_mutation {
                    refused.error_once_saved()
                } else {
                    refused.error()
                };
                Err(of_a_field(error, field))
            }
            _ => resolved,
        }
    }
}

/// `error`, in place of all that an operation asks for.
fn of_the_operation(refused: Refused) -> ServerError {
    ServerError {
        locations: Vec::new(),
        ..refused.error().into_server_error(Pos::default())
    }
}

/// `error`, in place of `field`, one of `Query` or `Mutation`.
fn of_a_field(error: Error, field: &Field) -> ServerError {
    let key = field.response_key();
    ServerError {
        path: vec![PathSegment::Field(key.node.to_string())],
        ..error.into_server_error(key.pos)
    }
}

/// The first [`MAX_ERRORS`] of `errors`, and one that says how many more there
/// are.
fn first_of(mut errors: Vec<ServerError>) -> Vec<ServerError> {
    let left_out = errors.len().saturating_sub(MAX_ERRORS);
    if left_out > 0 {
        errors.truncate(MAX_ERRORS);
        errors.shrink_to_fit();
        let message = format!("more errors, which are left out: {left_out}");
        errors.push(ServerError::new(message, None));
    }
    errors
}

/// What a selection set asks for, in the fragments that it spreads too. What
/// `@skip` or `@include` leaves out counts: async-graphql takes that out later.
#[derive(Clone, Copy, Default)]
struct Fields {
    /// How many fields it has, but not those inside them.
    count: usize,
    /// What the places of these take, as [`places`] says of the object that
    /// they make up.
    places: usize,
    /// That, and what the places of all the fields inside them take.
    with_all_inside: usize,
}

impl Fields {
    /// What `set`, of `document`, asks for. What each fragment does that it
    /// spreads goes to `known`.
    fn of(
        set: &SelectionSet,
        document: &ExecutableDocument,
        known: &mut HashMap<Name, Self>,
    ) -> Self {
        let fields = |selection: &Positioned<Selection>| match &selection.node {
            Selection::Field(field) => {
                let inside = Self::of(&field.node.selection_set.node, document, known);
                let place = place_of(&field.node);
                Self {
                    count: 1,
                    places: place,
                    with_all_inside: place + inside.with_all_inside,
                }
            }
            Selection::InlineFragment(inline) => {
                Self::of(&inline.node.selection_set.node, document, known)
            }
            Selection::FragmentSpread(spread) => {
                Self::of_a_fragment(&spread.node.fragment_name.node, document, known)
            }
        };
        set.items.iter().map(fields).sum()
    }

    fn of_a_fragment(
        name: &Name,
        document: &ExecutableDocument,
        known: &mut HashMap<Name, Self>,
    ) -> Self {
        if let Some(fields) = known.get(name) {
            return *fields;
        }
        // One that spreads itself never runs, but this must end for it too.
        known.insert(name.clone(), Self::default());
        let Some(fragment) = document.fragments.get(name) else {
            return Self::default();
        };
        let fields = Self::of(&fragment.node.selection_set.node, document, known);
        known.insert(name.clone(), fields);
        fields
    }
}

impl Sum for Fields {
    fn sum<I: Iterator<Item = Self>>(all: I) -> Self {
        all.fold(Self::default(), |sum, fields| Self {
            count: sum.count + fields.count,
            places: sum.places + fields.places,
            with_all_inside: sum.with_all_inside + fields.with_all_inside,
        })
    }
}

/// What the place of `field` takes in its object, with its name.
fn place_of(field: &Field) -> usize {
    PER_VALUE + field.response_key().node.len()
}

/// What an object or a list takes beside what its values hold themselves,
/// which was counted as each came.
fn places(value: &Value) -> usize {
    match value {
        Value::Object(fields) => fields.keys().map(|name| PER_VALUE + text(name)).sum(),
        Value::List(items) => PER_VALUE * items.len(),
        _ => 0,
    }
}

/// What a value that has no fields to choose from, or a list of them, takes
/// beside its own place. It may be JSON of any shape.
fn contents(value: &Value) -> usize {
    let values: usize = match value {
        Value::Null | Value::Number(_) | Value::Boolean(_) => 0,
        Value::String(value) => text(value),
        Value::Enum(name) => name.len(),
        // Its JSON is a list of numbers.
        Value::Binary(bytes) => 4 * bytes.len(),
        Value::List(items) => items.iter().map(contents).sum(),
        Value::Object(fields) => fields.values().map(contents).sum(),
    };
    places(value) + values
}

/// What a text takes in memory, or in the answer's JSON, where a control
/// character takes six bytes.
fn text(text: &str) -> usize {
    let more = |byte: u8| match byte {
        b'"' | b'\\' => 1,
        0..b' ' => 5,
        _ => 0,
    };
    text.len() + text.bytes().map(more).sum::<usize>()
}

/// What an error takes: its message, its path, which repeats the name of each
/// field that leads to it, and its codes.
fn failure(error: &ServerError) -> usize {
    let segment = |segment: &PathSegment| match segment {
        PathSegment::Field(name) => PER_SEGMENT + name.len(),
        PathSegment::Index(_) => PER_SEGMENT,
    };
    4 * PER_VALUE + text(&error.message) + error.path.iter().map(segment).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::atomic::{AtomicUsize, Ordering},
        task,
    };

    use async_graphql::{
        BatchResponse, Context, EmptySubscription, Json, Object, Request as Operation,
        Response as Answer, Schema,
    };
    use axum::{
        Router,
        body::to_bytes,
        middleware,
        routing::{get, post},
    };
    use http_body_util::BodyExt as _;
    use kernel::Actor;
    use serde_json::json;
    use tower::ServiceExt as _;
    use uuid::Uuid;

    use super::*;
    use crate::testing::logged;

    const ADA: Actor = Actor::user(Uuid::from_u128(1));
    const BOB: Actor = Actor::user(Uuid::from_u128(2));
    const CYD: Actor = Actor::user(Uuid::from_u128(3));
    const DAN: Actor = Actor::user(Uuid::from_u128(4));
    const EVE: Actor = Actor::user(Uuid::from_u128(5));

    /// A quarter of the room, which is one caller's share.
    const QUARTER: usize = MOST_HELD / 4;

    /// How many of the fields that count here have run.
    #[derive(Clone, Default)]
    struct Runs(Arc<AtomicUsize>);

    fn count(ctx: &Context<'_>) {
        let runs = &ctx.data_unchecked::<Runs>().0;
        runs.fetch_add(1, Ordering::Relaxed);
    }

    struct Thing;

    #[Object]
    impl Thing {
        async fn ready(&self, ctx: &Context<'_>) -> i32 {
            count(ctx);
            1
        }

        /// As one that asks the database: every other field of the answer has
        /// begun before it is done.
        async fn waits(&self, ctx: &Context<'_>) -> i32 {
            count(ctx);
            tokio::task::yield_now().await;
            1
        }

        async fn text(&self, bytes: usize) -> String {
            "x".repeat(bytes)
        }

        async fn inner(&self) -> Self {
            Self
        }

        /// Which JSON writes in two, six and six bytes.
        async fn odd(&self) -> &str {
            "\"\u{1}\u{1f}"
        }

        async fn texts(&self) -> [&str; 2] {
            ["aa", "bbb"]
        }

        async fn json(&self, values: usize) -> Json<serde_json::Value> {
            Json(json!({ "values": vec!["x"; values] }))
        }

        async fn fails(&self) -> async_graphql::Result<i32> {
            Err("no".into())
        }

        /// It is `null`, with an error beside it.
        async fn fails_to_null(&self, bytes: usize) -> Option<async_graphql::Result<i32>> {
            Some(Err("x".repeat(bytes).into()))
        }
    }

    struct Query;

    #[Object]
    impl Query {
        async fn thing(&self) -> Thing {
            Thing
        }

        async fn things(&self) -> Vec<Thing> {
            (0..100).map(|_| Thing).collect()
        }

        /// As a project's may, though GraphQL asks that no query writes.
        async fn mutation(&self) -> Mutation {
            Mutation
        }

        /// The last fails, and with it the whole list.
        async fn broken(&self) -> Vec<async_graphql::Result<Thing>> {
            let things = (0..20).map(|_| Ok(Thing));
            things.chain([Err("no".into())]).collect()
        }
    }

    struct Mutation;

    #[Object]
    impl Mutation {
        async fn write(&self, ctx: &Context<'_>, bytes: usize) -> String {
            count(ctx);
            "x".repeat(bytes)
        }

        async fn refuse(&self, ctx: &Context<'_>, bytes: usize) -> async_graphql::Result<i32> {
            count(ctx);
            Err("x".repeat(bytes).into())
        }

        async fn make(&self, ctx: &Context<'_>) -> Thing {
            count(ctx);
            Thing
        }
    }

    /// What `answers` gives an operation to count in, with whether one of its
    /// mutations ran.
    fn operation(answers: &LargeAnswers, has_mutated: bool) -> AnswerSize {
        let mut request = BatchRequest::Single(Operation::new(""));
        let sizes = answers.measure(Who::is(&ADA), &mut request);
        let size = sizes.expect("it has no mutation").remove(0);
        size.lock().has_mutated = has_mutated;
        size
    }

    /// The answers to `queries`, which Ada sends in one request, what they
    /// took, and how many of the fields that count ran for them. Or none ran,
    /// if there is not enough room for their mutations.
    async fn try_to_ask(
        answers: &LargeAnswers,
        queries: impl IntoIterator<Item = impl Into<Operation>>,
    ) -> Result<(Vec<Answer>, Vec<AnswerSize>, usize), Refused> {
        let schema = Schema::build(Query, Mutation, EmptySubscription)
            .extension(MeasuredAnswers)
            .limit_complexity(5_000)
            .finish();
        let runs = Runs::default();
        let batch = queries.into_iter().map(Into::into).collect();
        let mut batch = BatchRequest::Batch(batch).data(runs.clone());
        let sizes = answers.measure(Who::is(&ADA), &mut batch)?;
        let BatchResponse::Batch(answers) = schema.execute_batch(batch).await else {
            unreachable!("it was a batch");
        };
        Ok((answers, sizes, runs.0.load(Ordering::Relaxed)))
    }

    async fn ask(
        answers: &LargeAnswers,
        queries: &[&str],
    ) -> (Vec<Answer>, Vec<AnswerSize>, usize) {
        let asked = try_to_ask(answers, queries.iter().copied()).await;
        asked.expect("there is room for the mutations")
    }

    async fn ask_one(answers: &LargeAnswers, query: &str) -> (Answer, AnswerSize, usize) {
        let (mut answers, mut sizes, ran) = ask(answers, &[query]).await;
        (answers.remove(0), sizes.remove(0), ran)
    }

    /// The answer that `query` gets from an idle server.
    async fn answer(query: &str) -> Answer {
        ask_one(&LargeAnswers::default(), query).await.0
    }

    /// Each error's path, code and reason, and how long to wait, if it says.
    fn errors(answer: &Answer) -> Vec<(String, String, String, Option<u64>)> {
        let errors = answer.errors.iter().map(|error| {
            let error = serde_json::to_value(error).expect("it is JSON");
            let more = &error["extensions"];
            let path = error["path"].as_array().into_iter().flatten();
            let path: Vec<_> = path.filter_map(|name| name.as_str()).collect();
            let text = |key: &str| more[key].as_str().unwrap_or_default().to_owned();
            let wait = more["retryAfter"].as_u64();
            (path.join("."), text("code"), text("reason"), wait)
        });
        errors.collect()
    }

    /// Whether all that `answer` says is that it would be too large.
    fn is_too_large(answer: &Answer) -> bool {
        let errors = errors(answer);
        let reasons = errors.iter().map(|(_, _, reason, _)| reason.as_str());
        answer.data == Value::Null && reasons.eq(["graphql.answer_too_large"])
    }

    /// `field`, which takes so much, under as many names as make it `total`
    /// for a hundred things.
    fn named(total: usize, takes: usize, field: &str) -> String {
        let name = |i| format!("n{i}: {field} ");
        (0..total / 100 / takes).map(name).collect()
    }

    fn of_things(fields: &str) -> String {
        format!("{{ things {{ {fields} }} }}")
    }

    #[tokio::test]
    async fn each_value_counts_with_its_name_and_its_text() {
        for (query, values, text) in [
            ("{ thing { ready } }", 2, "thingready"),
            (
                "{ thing { a: ready ...F } } fragment F on Thing { b: ready }",
                3,
                "thingab",
            ),
            ("{ thing { __typename } }", 2, "thing__typename"),
            ("{ thing { text(bytes: 4) } }", 2, "thingtextxxxx"),
            ("{ thing { odd } }", 2, r#"thingodd\"\u0001\u001f"#),
            ("{ thing { texts } }", 4, "thingtextsaabbb"),
            ("{ thing { json(values: 3) } }", 6, "thingjsonvaluesxxx"),
            (
                "{ things { a: ready } }",
                201,
                &format!("things{}", "a".repeat(100)),
            ),
            // An error counts as four values, and with it the path to it. What
            // failed is not in the answer, and nor is an object of nothing else.
            (
                "{ thing { a: fails } }",
                5,
                &format!("thingnothinga{}", " ".repeat(2 * PER_SEGMENT)),
            ),
        ] {
            let (_, size, _) = ask_one(&LargeAnswers::default(), query).await;
            assert_eq!(
                size.lock().bytes,
                values * PER_VALUE + text.len(),
                "{query}"
            );
        }
    }

    /// So [`MAX_ANSWER`] is the most that its JSON takes too.
    #[tokio::test]
    async fn no_answer_is_larger_as_json_than_it_was_counted_for() {
        let odd = |i| format!("n{i}: odd ");
        let odd: String = (0..100).map(odd).collect();
        let wrong = |i| format!("{}{i} ", "wrong".repeat(200));
        let wrong: String = (0..200).map(wrong).collect();
        for query in [
            of_things("ready text(bytes: 9) odd texts fails json(values: 9)"),
            of_things(&odd),
            of_things(&named(1000, 1, "fails")),
            of_things(&wrong),
            // Its error quotes the line.
            format!("{{ {}", "\"\u{1}\" ".repeat(50_000)),
        ] {
            let (answer, size, _) = ask_one(&LargeAnswers::default(), &query).await;

            let json = serde_json::to_string(&answer).expect("it is JSON");
            let counted = size.lock().most;
            assert!(json.len() <= counted, "{} of {counted} bytes", json.len());
            assert_eq!(size.lock().refused, None);
        }
    }

    #[tokio::test]
    async fn an_answer_takes_so_much_at_most_whatever_makes_it_large() {
        let queries = |total: usize| {
            let long = |i| format!("{}{i}: ready ", "n".repeat(1000));
            let names = (0..total / 100 / (PER_VALUE + 1000)).map(long);
            [
                ("values", named(total, PER_VALUE, "ready")),
                ("names", names.collect()),
                ("text", named(total, 10_000, "text(bytes: 10000)")),
                ("JSON", named(total, 10 * PER_VALUE, "json(values: 10)")),
                ("errors", named(total, 4 * PER_VALUE, "fails")),
                ("types", named(total, PER_VALUE, "__typename")),
                // These take a twelfth of that once they are done.
                ("values that wait", named(total, UNDER_WAY, "waits")),
            ]
        };

        for (what, fields) in queries(MAX_ANSWER / 2) {
            let answer = answer(&of_things(&fields)).await;
            assert_ne!(answer.data, Value::Null, "{what}");
        }
        for (what, fields) in queries(2 * MAX_ANSWER) {
            let answer = answer(&of_things(&fields)).await;
            assert_eq!(answer.data, Value::Null, "{what}");
            let last = errors(&answer).pop().expect("there is one");
            assert_eq!(last.2, "graphql.answer_too_large", "{what}");
        }
    }

    /// Objects under way count what is done in them too: they keep it until
    /// all of it is.
    #[tokio::test]
    async fn no_more_is_put_together_of_an_answer_that_is_refused() {
        let total = 4 * MAX_ANSWER;
        let values = total / PER_VALUE;
        let typenames = named(total, PER_VALUE, "__typename");
        let in_fragments = format!(
            "{} fragment F on Thing {{ ... on Thing {{ ...G }} }} \
             fragment G on Thing {{ {typenames} }}",
            of_things("waits ...F")
        );
        for (query, all) in [
            (of_things(&named(total, PER_VALUE, "ready")), values),
            (of_things(&format!("waits {typenames}")), 100),
            (
                of_things(&format!("waits ... on Thing {{ {typenames} }}")),
                100,
            ),
            (in_fragments, 100),
            // Those beside what was too much have no error each.
            (
                format!("{{ thing {{ text(bytes: {MAX_ANSWER}) a: ready b: ready }} }}"),
                2,
            ),
        ] {
            let (answer, _, ran) = ask_one(&LargeAnswers::default(), &query).await;

            assert!(is_too_large(&answer));
            assert!(ran < all / 2, "{ran} of {all} ran");
        }
    }

    #[tokio::test]
    async fn a_value_counts_for_more_until_it_is_done() {
        let room = LargeAnswers::default();

        let (_, ready, _) = ask_one(&room, "{ things { a: ready } }").await;
        let (_, waited, _) = ask_one(&room, "{ things { a: waits } }").await;

        let [ready, waited] = [ready.lock(), waited.lock()];
        assert!(waited.most > 100 * UNDER_WAY, "{} bytes", waited.most);
        assert_eq!(waited.bytes, ready.bytes);
    }

    #[tokio::test]
    async fn values_that_are_dropped_before_they_are_done_count_no_more() {
        let query = "{ broken { waits } }";
        let (answer, size, _) = ask_one(&LargeAnswers::default(), query).await;

        assert_eq!(answer.errors.len(), 1);
        let size = size.lock();
        assert!(size.most > 20 * UNDER_WAY, "{} bytes", size.most);
        assert!(size.bytes < UNDER_WAY, "{} bytes", size.bytes);
    }

    /// Those that are done keep what they have.
    #[tokio::test]
    async fn what_a_refused_operation_has_not_done_yet_gets_an_error_each() {
        let too_much = named(2 * MAX_ANSWER, PER_VALUE, "ready");
        let query =
            format!("{{ a: thing {{ ready }} b: things {{ {too_much} }} c: thing {{ ready }} }}");

        let (answer, _, ran) = ask_one(&LargeAnswers::default(), &query).await;

        let too_large = |path: &str| {
            let [code, reason] = ["BAD_USER_INPUT", "graphql.answer_too_large"];
            (path.to_owned(), code.to_owned(), reason.to_owned(), None)
        };
        assert_eq!(errors(&answer), ["b", "c"].map(too_large));
        assert_eq!(answer.errors[0].locations[0].column, 22);
        let data = answer.data.into_json().expect("it is JSON");
        assert_eq!(data, json!({ "a": { "ready": 1 } }));
        assert!(ran < 2 * MAX_ANSWER / PER_VALUE);
    }

    /// No answer to them all is ever whole, so nobody is told to come again.
    #[tokio::test]
    async fn the_operations_of_a_batch_have_the_limit_between_them() {
        let too_much = of_things(&named(2 * MAX_ANSWER, PER_VALUE, "ready"));
        let most = of_things(&named(MAX_ANSWER * 2 / 3, PER_VALUE, "ready"));
        let write = "mutation { write(bytes: 1) }";

        let batch = [write, &too_much, &too_much, &most, &most, write];
        let (answers, ..) = ask(&LargeAnswers::default(), &batch).await;

        for refused in [1, 2, 4] {
            assert!(is_too_large(&answers[refused]), "the one at {refused}");
        }
        // What the others had is theirs again.
        for whole in [0, 3, 5] {
            assert_eq!(answers[whole].errors, [], "the one at {whole}");
            assert_ne!(answers[whole].data, Value::Null);
        }
    }

    /// The rest of its batch may have what it took beside that.
    #[tokio::test]
    async fn an_operation_that_is_done_has_room_for_what_is_in_its_answer() {
        let too_much = named(2 * MAX_ANSWER, PER_VALUE, "ready");
        let text = 10 * SMALL;
        let many = |times: usize, field: &str| -> String {
            let name = |i| format!("n{i}: {field} ");
            (0..times).map(name).collect()
        };
        for (query, takes) in [
            (of_things(&too_much), 0),
            // These two do not get to run: one is too complex, and the other
            // has an error for each of its first hundred fields.
            (format!("{{ {} }}", many(3_000, "thing { ready }")), 0),
            (
                format!("{{ {} }}", many(3_000, "wrong")),
                4 * PER_VALUE * MAX_ERRORS,
            ),
            (
                format!("{{ thing {{ text(bytes: {text}) }} things {{ {too_much} }} }}"),
                text,
            ),
            (of_things("waits"), 200 * PER_VALUE),
            (format!("mutation {{ refuse(bytes: {text}) }}"), text),
            ("mutation { write(bytes: 1) }".into(), 0),
            (
                format!("{{ thing {{ failsToNull(bytes: {text}) }} }}"),
                text,
            ),
        ] {
            let (_, size, _) = ask_one(&LargeAnswers::default(), &query).await;

            let size = size.lock();
            let about = takes..takes + 3 * STEP;
            assert!(about.contains(&size.has), "{} of {about:?}", size.has);
            assert_eq!(size.has % STEP, 0);
            assert_eq!(lock(&size.room).bytes, size.has);
        }
    }

    /// Whoever sends a change again that is saved makes it twice.
    #[tokio::test]
    async fn a_mutation_whose_answer_is_refused_is_said_to_be_saved_and_no_other_runs() {
        let mutations = format!(
            "mutation {{ a: write(bytes: 1) b: write(bytes: {MAX_ANSWER}) \
             c: write(bytes: 1) d: write(bytes: 1) }}"
        );

        let (answer, _, ran) = ask_one(&LargeAnswers::default(), &mutations).await;

        let error = |path: &str, code: &str, reason: &str| {
            (path.to_owned(), code.to_owned(), reason.to_owned(), None)
        };
        assert_eq!(
            errors(&answer),
            [
                error("b", "ANSWER_LEFT_OUT", "graphql.answer_left_out"),
                error("c", "BAD_USER_INPUT", "graphql.answer_too_large"),
                error("d", "BAD_USER_INPUT", "graphql.answer_too_large"),
            ]
        );
        let more = answer.errors[0].extensions.as_ref();
        let cause = more.and_then(|more| more.get("cause"));
        assert_eq!(cause, Some(&Value::from("graphql.answer_too_large")));
        let starts = ["this mutation ran, ", "this mutation did not run, but one "];
        for (error, start) in answer.errors.iter().zip([starts[0], starts[1], starts[1]]) {
            assert!(error.message.starts_with(start), "{}", error.message);
        }
        assert_eq!(
            answer.data.into_json().expect("it is JSON"),
            json!({ "a": "x" })
        );
        assert_eq!(ran, 2);
    }

    /// Which is what its caller needs to know.
    #[tokio::test]
    async fn a_mutation_that_failed_says_why_however_large_that_is() {
        let mutation = format!("mutation {{ refuse(bytes: {MAX_ANSWER}) }}");

        let answer = answer(&mutation).await;

        assert_eq!(answer.errors.len(), 1);
        assert_eq!(answer.errors[0].message.len(), MAX_ANSWER);
    }

    #[tokio::test]
    async fn an_operation_gets_a_hundred_errors_of_its_query_at_most() {
        let wrong = |names: usize| of_things(&named(names * 100, 1, "wrong"));

        let [some, many] = [answer(&wrong(100)).await, answer(&wrong(120)).await];

        assert_eq!(some.errors.len(), 100);
        assert_eq!(many.errors.len(), 101);
        assert_eq!(many.errors[..100], some.errors);
        let left_out = &many.errors[100].message;
        assert_eq!(left_out, "more errors, which are left out: 20");
    }

    /// Room for an answer of `caller`'s that takes so many bytes of it.
    fn room(of: &Arc<Rooms>, caller: &Actor, bytes: usize) -> Result<Room, Refused> {
        let mut room = of.room(Who::is(caller));
        room.resize(SMALL + bytes).map(|()| room)
    }

    /// All of it, in four parts of equal size.
    fn everyones(rooms: &Arc<Rooms>) -> [Room; 4] {
        all_but(0, rooms)
    }

    /// All that the others may have, so that Ada finds `left` at most.
    fn all_but(left: usize, rooms: &Arc<Rooms>) -> [Room; 4] {
        let mut taken = [&BOB, &CYD, &DAN, &EVE]
            .map(|caller| room(rooms, caller, QUARTER).expect("it is free"));
        let first = taken[0].resize(SMALL + QUARTER - left);
        first.expect("it is less than it was");
        taken
    }

    #[test]
    fn a_caller_has_a_quarter_of_the_room_at_most() {
        let rooms = Rooms::of("");
        let mut adas = [QUARTER - 1, 1].map(|bytes| room(&rooms, &ADA, bytes).ok());
        assert!(adas.iter().all(Option::is_some));
        let over_share = Refused::OverShare(QUARTER + 1);
        assert_eq!(room(&rooms, &ADA, 1).err(), Some(over_share));

        // What is left is for the others.
        let others = [&BOB, &CYD, &DAN].map(|caller| room(&rooms, caller, QUARTER).ok());
        assert!(others.iter().all(Option::is_some));
        let no_room = Refused::NoRoom(MOST_HELD + 1);
        assert_eq!(room(&rooms, &EVE, 1).err(), Some(no_room));

        let first = adas[0].as_mut().expect("it has some");
        assert_eq!(first.resize(SMALL + QUARTER), Err(over_share));
        assert_eq!(first.resize(SMALL + 10), Ok(()));
        assert!(room(&rooms, &EVE, QUARTER - 11).is_ok());

        drop((adas, others));
        assert!(room(&rooms, &ADA, QUARTER).is_ok());
        let taken = rooms.taken();
        assert_eq!((taken.all, taken.by_caller.len()), (0, 0));
    }

    /// A project's own route may send one.
    #[test]
    fn an_answer_may_be_larger_than_either_limit_if_it_is_the_only_one() {
        let rooms = Rooms::of("");

        let adas = room(&rooms, &ADA, QUARTER + 1).expect("she has no other");
        let over_share = Refused::OverShare(QUARTER + 2);
        assert_eq!(room(&rooms, &ADA, 1).err(), Some(over_share));
        assert!(room(&rooms, &BOB, 1).is_ok());
        let no_room = Refused::NoRoom(QUARTER + 1 + MOST_HELD);
        assert_eq!(room(&rooms, &BOB, MOST_HELD).err(), Some(no_room));
        drop(adas);

        let bobs = room(&rooms, &BOB, 2 * MOST_HELD).expect("there is no other");
        for caller in [&ADA, &BOB] {
            assert!(room(&rooms, caller, 1).is_err());
            assert!(room(&rooms, caller, 0).is_ok(), "a small one needs none");
        }
        drop(bobs);
        assert!(room(&rooms, &ADA, 1).is_ok());
    }

    #[tokio::test]
    async fn an_operation_that_finds_no_room_is_told_when_to_try_again() {
        let text = |bytes: usize| format!("{{ thing {{ text(bytes: {bytes}) }} }}");
        let long_line = format!("{{ {}", "] ".repeat(SMALL));
        let wrong = |i| format!("{}{i} ", "wrong".repeat(200));
        let wrong: String = (0..90).map(wrong).collect();
        let over_share = ("TOO_MANY_REQUESTS", "request.too_many_large_answers");
        let no_room = ("SERVICE_UNAVAILABLE", "request.at_capacity");

        for (code, reason) in [over_share, no_room] {
            let answers = LargeAnswers::default();
            let _taken = if reason == over_share.1 {
                vec![room(&answers.under_way, &ADA, QUARTER).expect("it is free")]
            } else {
                everyones(&answers.under_way).into()
            };
            let (log, _logged) = logged();

            let (small, ..) = ask_one(&answers, &text(50_000)).await;
            assert_eq!(small.errors, [], "it needs none");
            for (query, path) in [
                (text(SMALL), "thing"),
                (long_line.clone(), ""),
                (of_things(&wrong), ""),
                (format!("{{ {}: __typename }}", "a".repeat(SMALL)), ""),
            ] {
                let (refused, ..) = ask_one(&answers, &query).await;

                assert_eq!(refused.data, Value::Null);
                let error = (path.to_owned(), code.to_owned(), reason.to_owned(), Some(5));
                assert_eq!(errors(&refused), [error]);
                let places = refused.errors[0].locations.len();
                assert_eq!(places, usize::from(!path.is_empty()));
            }
            assert!(log.text().contains("was refused"));
        }
    }

    /// Whoever sends one again makes the change twice that ran.
    #[tokio::test]
    async fn an_operation_of_which_a_mutation_ran_is_not_told_to_try_again() {
        let [left_out, no_room] = ["graphql.answer_left_out", "request.at_capacity"];
        for (bytes, expected) in [
            (SMALL, vec![left_out, no_room]),
            // Beside its answer, there is no room for a small one.
            (SMALL - AHEAD, vec![no_room]),
        ] {
            let answers = LargeAnswers::default();
            let _everyones = everyones(&answers.under_way);
            let mutations = format!("mutation {{ write(bytes: {bytes}) b: write(bytes: 1) }}");

            let (answer, _, ran) = ask_one(&answers, &mutations).await;

            let errors = errors(&answer);
            let reasons = errors.iter().map(|(_, _, reason, _)| &**reason);
            assert_eq!(reasons.collect::<Vec<_>>(), expected);
            assert!(errors.iter().all(|(_, _, _, wait)| wait.is_none()));
            let did_not_run = &answer.errors[expected.len() - 1].message;
            assert!(did_not_run.contains("one before it may"), "{did_not_run}");
            assert_eq!(ran, 1);
        }
    }

    /// Whoever sent it again would else make those changes twice that it made.
    #[tokio::test]
    async fn an_operation_runs_none_of_its_mutations_if_there_is_no_room_for_all() {
        // Each answer is as large as there is to be room for.
        let names = |of: &str| -> String { (0..20).map(|i| format!("{of}{i}: ready ")).collect() };
        let make = |i| format!("m{i}: make {{ {} ...F text(bytes: {EACH}) }} ", names("a"));
        let makes: String = (0..10).map(make).collect();
        let mutations = format!(
            "mutation {{ {makes} }} \
             fragment F on Thing {{ inner {{ {} }} ... on Thing {{ {} }} }}",
            names("b"),
            names("c")
        );
        let (_, idle, all) = ask_one(&LargeAnswers::default(), &mutations).await;
        let needs = idle.lock().most.next_multiple_of(STEP) - SMALL;

        for left in [needs, needs - 1] {
            let answers = LargeAnswers::default();
            let _others = all_but(left, &answers.under_way);
            let (log, _logged) = logged();

            let asked = try_to_ask(&answers, [&*mutations]).await;

            if left == needs {
                let (answers, _, ran) = asked.expect("there is room for all");
                assert_eq!(answers[0].errors, []);
                assert_eq!(ran, all);
            } else {
                assert_eq!(asked.err(), Some(Refused::NoRoom(MOST_HELD + 1)));
                assert_eq!(log.text().matches("was refused").count(), 1);
            }
        }
    }

    #[tokio::test]
    async fn ten_small_mutations_of_an_operation_run_however_full_the_room_is() {
        let answers = LargeAnswers::default();
        let _everyones = everyones(&answers.under_way);
        for (many, run) in [(10, true), (15, false)] {
            let write = |i| format!("n{i}: write(bytes: {EACH}) ");
            let writes: String = (0..many).map(write).collect();

            let asked = try_to_ask(&answers, [format!("mutation {{ {writes} }}")]).await;

            let ran = asked.map(|(answers, _, ran)| (answers[0].errors.len(), ran));
            assert_eq!(ran.ok(), run.then_some((0, many)));
        }
    }

    /// Else one would lose its answer only because others came with it. They
    /// say so again if they are asked, and it may not.
    #[tokio::test]
    async fn a_mutation_of_a_batch_has_as_much_room_as_in_a_request_of_its_own() {
        let query = "{ thing { ready } }";
        let write = format!("mutation {{ write(bytes: {}) }}", SMALL - STEP);
        let batch = [query, &write, &write, query, &write];
        for left in [2 * SMALL, 2 * SMALL - 1] {
            let answers = LargeAnswers::default();
            let _others = all_but(left, &answers.under_way);

            let asked = try_to_ask(&answers, batch).await;

            if left < 2 * SMALL {
                assert_eq!(asked.err(), Some(Refused::NoRoom(MOST_HELD + 1)));
                continue;
            }
            let (answers, _, ran) = asked.expect("there is room for each");
            assert_eq!(ran, 3);
            for (answer, asked) in answers.iter().zip(batch) {
                let errors = errors(answer);
                let told = errors.iter().map(|(_, _, reason, wait)| (&**reason, *wait));
                let expected = (asked == query).then_some(("request.at_capacity", Some(5)));
                assert_eq!(told.collect::<Vec<_>>(), Vec::from_iter(expected));
            }
        }
    }

    #[tokio::test]
    async fn only_the_operation_that_runs_finds_room_for_its_mutations() {
        let answers = LargeAnswers::default();
        let _everyones = everyones(&answers.under_way);
        let write = |i| format!("n{i}: write(bytes: 1) ");
        let writes: String = (0..20).map(write).collect();
        let document = format!("query Read {{ thing {{ ready }} }} mutation Write {{ {writes} }}");
        for (name, expected) in [
            (Some("Read"), Some(1)),
            (Some("Write"), None),
            // async-graphql runs neither.
            (Some("Other"), Some(0)),
            (None, Some(0)),
        ] {
            let mut request = Operation::new(&*document);
            request.operation_name = name.map(Into::into);

            let asked = try_to_ask(&answers, [request]).await;

            assert_eq!(asked.ok().map(|(.., ran)| ran), expected, "{name:?}");
        }
    }

    /// It has no size, and is refused.
    #[tokio::test]
    async fn a_fragment_that_spreads_itself_is_left_to_async_graphql() {
        let spreads_itself = "{ thing { ...F } } fragment F on Thing { ready ...G } \
                              fragment G on Thing { ...F }";

        let (answer, _, ran) = ask_one(&LargeAnswers::default(), spreads_itself).await;

        assert_ne!(answer.errors, []);
        assert_eq!(ran, 0);
    }

    /// No answer to them would be whole.
    #[tokio::test]
    async fn no_mutation_runs_if_all_ask_for_more_than_an_answer_may_take() {
        let long = |i| format!("{}{i}: ready ", "n".repeat(1000));
        let names: String = (0..100).map(long).collect();
        let make = |i| format!("m{i}: make {{ ...F }} ");
        let makes: String = (0..70).map(make).collect();
        let mutations = format!("mutation {{ {makes} }} fragment F on Thing {{ {names} }}");

        let asked = try_to_ask(&LargeAnswers::default(), [mutations]).await;

        assert_eq!(asked.err(), Some(Refused::TooLarge));
    }

    /// Whoever sends that query again makes the change twice.
    #[tokio::test]
    async fn what_a_query_writes_counts_as_a_mutation() {
        let query = "{ mutation { write(bytes: 1) } }";

        let (answer, size, _) = ask_one(&LargeAnswers::default(), query).await;

        assert_eq!(answer.errors, []);
        assert!(size.has_mutated());
    }

    /// Else a few callers who take none of theirs would keep everyone from
    /// ordinary pages.
    #[tokio::test]
    async fn answers_that_wait_for_their_clients_leave_the_others_their_room() {
        let answers = LargeAnswers::default();
        let text = format!("{{ thing {{ text(bytes: {}) }} }}", 2 * SMALL);

        let _untaken = everyones(&answers.unread);
        let (put_together, ..) = ask_one(&answers, &text).await;

        assert_eq!(put_together.errors, []);
        assert!(room(&answers.unread, &ADA, 1).is_err());
    }

    /// They have one connection.
    #[tokio::test]
    async fn the_answers_to_a_request_share_what_they_take_without_room() {
        let answers = LargeAnswers::default();
        let _adas = room(&answers.under_way, &ADA, QUARTER).expect("it is free");
        let two_thirds = format!("{{ thing {{ text(bytes: {}) }} }}", SMALL * 2 / 3);

        let (both, ..) = ask(&answers, &[&two_thirds, &two_thirds]).await;

        let errors = both.iter().map(|answer| answer.errors.len());
        assert_eq!(errors.collect::<Vec<_>>(), [0, 1]);
    }

    fn hold(rooms: &Arc<Rooms>, body: Body) -> Body {
        let held = rooms.room(Who::is(&ADA)).hold(body);
        held.expect("there is room")
    }

    /// hyper drops an answer's body once it has the last piece, and that one
    /// once it has written it.
    #[tokio::test]
    async fn an_answer_that_is_not_small_has_room_until_it_is_written() {
        for (bytes, takes) in [(SMALL, 0), (SMALL + 1, 1), (3 * SMALL, 2 * SMALL)] {
            let rooms = Rooms::of("");
            let mut body = hold(&rooms, Body::from(vec![7; bytes]));
            assert_eq!(body.size_hint().exact(), Some(bytes as u64));
            assert!(!body.is_end_stream());

            let piece = body.frame().await.expect("a piece").expect("it is whole");
            assert!(body.is_end_stream());
            drop(body);
            assert_eq!(rooms.taken().all, takes);

            assert_eq!(piece.into_data().expect("it is data"), vec![7; bytes]);
            assert_eq!(rooms.taken().all, 0);
        }
    }

    /// The content of a file, say.
    struct Pieces {
        left: VecDeque<Poll<Vec<u8>>>,
        is_sized: bool,
    }

    impl HttpBody for Pieces {
        type Data = Bytes;
        type Error = axum::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut task::Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
            let Some(next) = self.left.pop_front() else {
                return Poll::Ready(None);
            };
            if next.is_pending() {
                cx.waker().wake_by_ref();
            }
            next.map(|piece| Some(Ok(Frame::data(piece.into()))))
        }

        fn size_hint(&self) -> SizeHint {
            let len = |piece: &Poll<Vec<u8>>| match piece {
                Poll::Ready(piece) => piece.len() as u64,
                Poll::Pending => 0,
            };
            if self.is_sized {
                SizeHint::with_exact(self.left.iter().map(len).sum())
            } else {
                SizeHint::default()
            }
        }
    }

    #[tokio::test]
    async fn of_an_answer_that_comes_in_pieces_only_what_is_there_has_room() {
        let piece = |byte, bytes| Poll::Ready(vec![byte; bytes]);
        let large_first = [piece(1, 2 * SMALL), Poll::Pending, piece(2, SMALL)];
        for (pieces, is_sized, takes) in [
            (large_first.clone(), true, SMALL),
            // As a download is, which has limits of its own (ADR 0151).
            (large_first, false, 0),
            (
                [piece(1, SMALL), Poll::Pending, piece(2, 2 * SMALL)],
                true,
                0,
            ),
            (
                [Poll::Pending, piece(1, 2 * SMALL), piece(2, SMALL)],
                true,
                0,
            ),
        ] {
            let rooms = Rooms::of("");
            let whole = pieces.iter().flat_map(|piece| match piece {
                Poll::Ready(piece) => piece.clone(),
                Poll::Pending => Vec::new(),
            });
            let whole: Vec<u8> = whole.collect();

            let left = pieces.into();
            let body = hold(&rooms, Body::new(Pieces { left, is_sized }));

            assert_eq!(rooms.taken().all, takes);
            let size = is_sized.then_some(3 * SMALL as u64);
            assert_eq!(body.size_hint().exact(), size);
            let taken = to_bytes(body, usize::MAX).await.expect("it is whole");
            assert_eq!(taken, whole);
        }
    }

    /// The answers of `routes` to `caller`, with [`hold_large_answers`]
    /// around them.
    async fn call(
        routes: Router,
        answers: &LargeAnswers,
        (method, path): (Method, &str),
        caller: Actor,
    ) -> Response {
        let held = middleware::from_fn_with_state(answers.clone(), hold_large_answers);
        let request = Request::builder().method(method).uri(path);
        let request = request.extension(caller).body(Body::empty());
        let answer = routes.layer(held).oneshot(request.expect("a request"));
        answer.await.expect("it never fails")
    }

    /// It is counted once, and what resolvers said of it goes with it.
    #[tokio::test]
    async fn an_answer_of_graphql_has_room_from_when_it_is_json() {
        let around = r#"{"data":""}"#.len();
        for (length, takes) in [
            (SMALL, 0),
            (SMALL + 1, 1),
            // Counted twice, it would be over its caller's share.
            (QUARTER, QUARTER - SMALL),
        ] {
            let answers = LargeAnswers::default();
            let text = "x".repeat(length - around);
            let json = json!({ "data": text }).to_string();
            let shared = answers.clone();
            let respond = async move || {
                let mut answer = Answer::new(text);
                let said = HeaderValue::from_static("so");
                answer.http_headers.insert("x-said", said);
                let answer = BatchResponse::Single(answer);
                let response = shared.respond(Who::is(&ADA), answer, &[]);
                // The layer has not seen it yet.
                assert_eq!(shared.unread.taken().all, takes);
                response
            };

            let routes = Router::new().route("/", get(respond));
            let response = call(routes, &answers, (Method::GET, "/"), ADA).await;

            assert_eq!(response.status(), StatusCode::OK);
            let headers = response.headers();
            assert_eq!(headers[header::CONTENT_TYPE], GRAPHQL_RESPONSE);
            assert_eq!(headers["x-said"], "so");
            let body = to_bytes(response.into_body(), usize::MAX).await;
            let body = body.expect("it is whole");
            assert_eq!(body, json);
            assert_eq!(answers.unread.taken().all, takes);
            drop(body);
            assert_eq!(answers.unread.taken().all, 0);
        }
    }

    /// The others may be sent again, and what these say may be said only once.
    #[tokio::test]
    async fn of_a_batch_that_finds_no_room_those_that_ran_a_mutation_keep_their_answers() {
        let answers = LargeAnswers::default();
        let _taken = everyones(&answers.unread);
        let (log, _logged) = logged();
        // To answers of so many bytes, each with whether a mutation ran for it.
        let respond = async |batch: &[(usize, bool)]| {
            let texts = batch.iter().map(|(bytes, _)| "x".repeat(*bytes));
            let answer = BatchResponse::Batch(texts.map(Answer::new).collect());
            let ran = batch.iter().map(|(_, ran)| operation(&answers, *ran));
            let ran: Vec<_> = ran.collect();
            let response = answers.respond(Who::is(&ADA), answer, &ran);
            let status = response.status();
            let waits = response.headers().contains_key(header::RETRY_AFTER);
            let body = to_bytes(response.into_body(), usize::MAX).await;
            let body = serde_json::from_slice(&body.expect("it is whole"));
            let body: serde_json::Value = body.expect("it is JSON");
            (status, waits, body)
        };

        // Beside the brackets and the commas, all that there is without room.
        let all = SMALL - r#"[{"data":""},,]"#.len();
        for (batch, left_out) in [
            // The largest first, until there is room for the others.
            (vec![(3, true), (1, false), (SMALL, false)], vec![2]),
            (
                vec![(all / 2, false), (all / 2, true), (2, false), (all, false)],
                vec![0, 3],
            ),
            // The error that they get needs no room.
            (vec![(1, false), (all, true), (1, false)], vec![0, 2]),
        ] {
            let (status, _, body) = respond(&batch).await;
            assert_eq!(status, StatusCode::OK);
            for (i, (bytes, _)) in batch.iter().enumerate() {
                if left_out.contains(&i) {
                    assert_eq!(body[i]["data"], json!(null), "{i} of {left_out:?}");
                    let more = &body[i]["errors"][0]["extensions"];
                    assert_eq!(more["reason"], "request.at_capacity");
                    assert_eq!(more["retryAfter"], 5);
                } else {
                    let text = body[i]["data"].as_str().map(str::len);
                    assert_eq!(text, Some(*bytes), "{i}, but not {left_out:?}");
                }
            }
        }

        for (batch, waits_first) in [
            ([(SMALL, false), (1, false)], true),
            ([(SMALL, true), (1, false)], false),
        ] {
            let (status, waits, body) = respond(&batch).await;
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(body["code"], "request.at_capacity");
            assert_eq!(waits, waits_first);
        }
        assert_eq!(log.text().matches("was refused").count(), 1);
    }

    #[test]
    fn an_answer_keeps_no_more_memory_than_it_fills() {
        let mut grown = Vec::with_capacity(4 * SMALL);
        grown.resize(3 * SMALL, 7);

        assert_eq!(exactly(grown.into()).capacity(), 3 * SMALL);
    }

    #[tokio::test]
    async fn an_answer_that_finds_no_room_is_refused() {
        let large = async || vec![7; SMALL + 1];
        let answers = LargeAnswers::default();
        let of_graphql = |has_mutated| {
            let answers = answers.clone();
            async move |CurrentActor(caller): CurrentActor| {
                let answer = BatchResponse::Single(Answer::new("x".repeat(SMALL)));
                let operation = operation(&answers, has_mutated);
                answers.respond(Who::is(&caller), answer, &[operation])
            }
        };
        let document = Bytes::from(vec![7; SMALL + 1]);
        let routes = Router::new()
            .route("/small", get(async || vec![7; SMALL]))
            .route("/large", get(large).post(large))
            .route("/query", post(of_graphql(false)))
            .route("/mutation", post(of_graphql(true)))
            .route("/shared", get(async move || document.clone()));
        let _taken = everyones(&answers.unread);
        let (log, _logged) = logged();

        let [ok, too_many, unavailable] = [
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::SERVICE_UNAVAILABLE,
        ];
        let [over_share, no_room] = ["request.too_many_large_answers", "request.at_capacity"];
        let calls = [
            (Method::GET, "/large", ADA, unavailable, no_room, Some("5")),
            (Method::GET, "/large", BOB, too_many, over_share, Some("5")),
            (Method::POST, "/query", ADA, unavailable, no_room, Some("5")),
            (Method::POST, "/query", BOB, too_many, over_share, Some("5")),
            // They may have written something.
            (Method::POST, "/large", ADA, unavailable, no_room, None),
            (Method::POST, "/large", BOB, unavailable, no_room, None),
            (Method::POST, "/mutation", BOB, unavailable, no_room, None),
            // These take nothing.
            (Method::GET, "/small", BOB, ok, "", None),
            (Method::HEAD, "/large", BOB, ok, "", None),
            (Method::GET, "/shared", BOB, ok, "", None),
        ];
        for (i, (method, path, caller, status, code, wait)) in calls.into_iter().enumerate() {
            let what = format!("{method} {path}");
            let answer = call(routes.clone(), &answers, (method, path), caller).await;

            assert_eq!(answer.status(), status, "{what}");
            let told = answer.headers().get(header::RETRY_AFTER);
            assert_eq!(told.map(|wait| wait.to_str().expect("a number")), wait);
            let unlogged = answer.extensions().get::<Unlogged>().is_some();
            assert_eq!(unlogged, status == unavailable, "{what}");
            if status != ok {
                let body = to_bytes(answer.into_body(), usize::MAX).await;
                let problem: serde_json::Value =
                    serde_json::from_slice(&body.expect("it is whole")).expect("it is JSON");
                assert_eq!(problem["code"], code, "{what}");
            }
            // Each reason once, however many are refused.
            let logged = log.text().matches("was refused").count();
            assert_eq!(logged, 2.min(i + 1), "{what}");
        }
        let log = log.text();
        for whose in ["all", "its caller's"] {
            let which = format!("with it, {whose} large answers that wait for their clients would");
            assert!(log.contains(&which), "{log}");
        }
    }
}
