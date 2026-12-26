//! What large answers take of the server's memory (ADR 0154).
//!
//! An answer is put together whole, and hyper keeps it until its client has
//! taken it, however large it is. A GraphQL query may ask for a field of each
//! item of a page under a thousand names, so one request of 60 KB took 1.5
//! GiB. So what a GraphQL answer takes is counted while it is put together,
//! and past [`MAX_ANSWER`], its operation fails. And whatever is not small,
//! over REST too, needs room in [`MOST_HELD`], which all such answers share,
//! until its client has taken it.

use std::{
    collections::HashMap,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use async_graphql::{
    Name, PathSegment, Pos, Positioned, QueryPathSegment, Response as Answer, ServerError,
    ServerResult, ValidationResult, Value, Variables,
    async_trait::async_trait,
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextExecute, NextParseQuery, NextResolve,
        NextValidation, ResolveInfo,
    },
    parser::types::{ExecutableDocument, Selection, SelectionSet},
};
use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use http_body::{Frame, SizeHint};
use kernel::{Actor, AppError};
use web::{CurrentActor, Unlogged, Who, graphql_error, problem, retry_after_secs};

use crate::rate_limits::{LOG_EVERY, LastLogged};

/// The most that all answers which are not small take at once.
const MOST_HELD: usize = 64 * 1024 * 1024;

/// One caller's take that divided by this at most, so that no caller can keep
/// all the others out.
const SHARE: usize = 4;

/// What an answer takes without room of its own: each connection has as much
/// for what it is about to send. A larger one gets room in steps of this.
const SMALL: usize = 64 * 1024;

/// The most that the answers to one `POST /graphql` take while they are put
/// together, across its batch: [`PER_VALUE`] for each value, its name and its
/// text, and [`UNDER_WAY`] for each that is not done. That is some 30,000
/// values, where a page of 100 items with ten fields each has 1,000. Raise it
/// when a real client needs more.
pub const MAX_ANSWER: usize = 8 * 1024 * 1024;

/// What async-graphql keeps of a value beside its name and its text, about and
/// at most: its place in an object that has just made room for as many again.
const PER_VALUE: usize = 256;

/// What async-graphql keeps, about, of a value that is not done, such as one
/// whose resolver waits for the database.
const UNDER_WAY: usize = 3 * 1024;

/// The most errors that async-graphql's checks report to one `POST /graphql`,
/// across its batch: they find one in each field that does not exist, so a
/// request of 20 KB got 9,800, in 0.9 MB. graphql-js stops at 100 too.
pub const MAX_ERRORS: usize = 100;

/// How long a caller whose answer found no room is asked to wait.
const WAIT: Duration = Duration::from_secs(5);

/// The code of a refusal for want of room. Once shipped, it never changes.
const AT_CAPACITY: &str = "request.at_capacity";

const NO_ROOM: &str = "this server has no room for an answer of this size now, since it holds as \
                       many as it may, or as many of yours as it does for one caller: try again \
                       in a moment, or ask for less at once; what the request wrote may have been \
                       saved";

/// The room that answers which are not small share, [`MOST_HELD`].
#[derive(Clone, Default)]
pub struct LargeAnswers(Arc<Shared>);

#[derive(Default)]
struct Shared {
    taken: Mutex<Taken>,
    logged: LastLogged,
}

/// In bytes.
#[derive(Default)]
struct Taken {
    all: usize,
    /// By each caller who has some.
    by_caller: HashMap<Who, usize>,
}

/// There is no room for the answer.
#[derive(Debug, PartialEq, Eq)]
struct Full;

impl LargeAnswers {
    fn taken(&self) -> MutexGuard<'_, Taken> {
        self.0.taken.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Room for an answer of `who`'s, of no size yet.
    fn room(&self, who: Who) -> Room {
        Room {
            answers: self.clone(),
            who,
            bytes: 0,
        }
    }

    /// What a request gets whose answer found no room.
    fn refuse(&self) -> Response {
        let mut response = problem(StatusCode::SERVICE_UNAVAILABLE, AT_CAPACITY, NO_ROOM);
        response.headers_mut().insert(
            header::RETRY_AFTER,
            HeaderValue::from(retry_after_secs(WAIT)),
        );
        // `Room::grow` has logged it.
        response.extensions_mut().insert(Unlogged);
        response
    }

    /// `body`, with room for what it has in memory until its client has taken
    /// that, unless it is small.
    fn hold(&self, who: Who, mut body: Body) -> Result<Body, Full> {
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
            Ok(Ok(piece)) => {
                let mut room = self.room(who);
                room.grow(piece.len())?;
                Ok(Frame::data(Bytes::from_owner(Held { piece, _room: room })))
            }
            Ok(Err(trailers)) => Ok(trailers),
            Err(error) => Err(error),
        };
        Ok(Body::new(Begun {
            first: Some(first),
            rest: body,
        }))
    }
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
    let (head, body) = next.run(request).await.into_parts();
    match answers.hold(Who::is(&caller), body) {
        Ok(body) => Response::from_parts(head, body),
        Err(Full) => answers.refuse(),
    }
}

/// Room for an answer, for as long as this is kept.
struct Room {
    answers: LargeAnswers,
    who: Who,
    bytes: usize,
}

impl Room {
    fn grow(&mut self, bytes: usize) -> Result<(), Full> {
        let mut taken = self.answers.taken();
        let all = taken.all + bytes;
        let own = taken.by_caller.get(&self.who).copied().unwrap_or(0);
        // One answer may be larger than a caller's share, if it is their only
        // one: a project's own route may send such.
        let too_many = own > 0 && own + bytes > MOST_HELD / SHARE;
        if all > MOST_HELD || too_many {
            drop(taken);
            if self.answers.0.logged.is_due(Instant::now()) {
                tracing::warn!(
                    "an answer was refused, since it found no room: with it, large answers would \
                     take {all} bytes at once, of {MOST_HELD}, and its caller's {}, of {}; others \
                     that are refused in the next {LOG_EVERY:?} are not logged",
                    own + bytes,
                    MOST_HELD / SHARE,
                );
            }
            return Err(Full);
        }
        taken.all = all;
        taken.by_caller.insert(self.who, own + bytes);
        self.bytes += bytes;
        Ok(())
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut taken = self.answers.taken();
        taken.all -= self.bytes;
        if let Some(own) = taken.by_caller.get_mut(&self.who) {
            *own -= self.bytes;
            if *own == 0 {
                taken.by_caller.remove(&self.who);
            }
        }
    }
}

/// An answer, with its room: hyper drops the body once it has the last piece,
/// and that once it is written.
struct Held {
    piece: Bytes,
    _room: Room,
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        &self.piece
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

/// What the answers to one `POST /graphql` take while they are put together.
/// Every operation of its batch has it in its data, where [`MeasuredAnswers`]
/// finds it.
#[derive(Clone)]
pub struct AnswerSize(Arc<Mutex<Size>>);

struct Size {
    bytes: usize,
    /// The most that it has been.
    most: usize,
    /// For all but the first [`SMALL`] of that.
    room: Room,
    refused: Option<Refused>,
    /// How many errors async-graphql's checks have found.
    errors: usize,
}

/// Why an operation gets no answer.
#[derive(Debug, Clone, Copy)]
enum Refused {
    /// Its request's would take more than [`MAX_ANSWER`].
    TooLarge,
    /// It would take more than there is room for.
    NoRoom,
}

impl From<Refused> for AppError {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::TooLarge => Self::too_large(
                "graphql.answer_too_large",
                format!(
                    "the answers to a request may take up to {} KiB, counting {PER_VALUE} bytes \
                     for each value beside its name and its text: ask for fewer fields, or \
                     shorter pages, at once; what a mutation wrote is saved",
                    MAX_ANSWER / 1024
                ),
            ),
            Refused::NoRoom => Self::too_many_requests(AT_CAPACITY, NO_ROOM, WAIT),
        }
    }
}

impl AnswerSize {
    pub fn new(answers: &LargeAnswers, caller: &Actor) -> Self {
        Self(Arc::new(Mutex::new(Size {
            bytes: 0,
            most: 0,
            room: answers.room(Who::is(caller)),
            refused: None,
            errors: 0,
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Size> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn refused(&self) -> Option<Refused> {
        self.lock().refused
    }

    fn grow(&self, bytes: usize) {
        let mut size = self.lock();
        size.bytes += bytes;
        if size.bytes <= size.most {
            return;
        }
        let steps = size.bytes / SMALL - size.most / SMALL;
        size.most = size.bytes;
        if size.refused.is_some() {
            return;
        }
        if size.most > MAX_ANSWER {
            size.refused = Some(Refused::TooLarge);
        } else if steps > 0 && size.room.grow(steps * SMALL).is_err() {
            size.refused = Some(Refused::NoRoom);
        }
    }

    /// Counts a value that is not done until this is dropped, with the
    /// `places` of its fields: those that are done wait in it for the others.
    fn under_way(&self, places: usize) -> UnderWay<'_> {
        let bytes = UNDER_WAY + places;
        self.grow(bytes);
        UnderWay { size: self, bytes }
    }

    /// The first of `errors`, as many as the request may still have, and one
    /// that says how many more there are.
    fn first_of(&self, mut errors: Vec<ServerError>) -> Vec<ServerError> {
        let mut size = self.lock();
        let most = MAX_ERRORS.saturating_sub(size.errors);
        size.errors += errors.len();
        let left_out = errors.len().saturating_sub(most);
        if left_out > 0 {
            errors.truncate(most);
            errors.shrink_to_fit();
            let message = format!("{left_out} more errors, which are left out");
            errors.push(ServerError::new(message, None));
        }
        errors
    }
}

struct UnderWay<'a> {
    size: &'a AnswerSize,
    bytes: usize,
}

impl Drop for UnderWay<'_> {
    fn drop(&mut self) {
        self.size.lock().bytes -= self.bytes;
    }
}

/// Counts what each operation's answer takes towards its request's
/// [`AnswerSize`], if it has one. Once that is refused, no more of the answer
/// is put together, and the operation fails; but the mutations that it asks
/// for all run, so that what it writes does not hang on what it reads back.
pub struct MeasuredAnswers;

impl ExtensionFactory for MeasuredAnswers {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Measured::default())
    }
}

/// The extension that async-graphql makes for each operation.
#[derive(Default)]
struct Measured {
    /// What [`places_for`] says of each fragment.
    fragments: OnceLock<HashMap<Name, usize>>,
}

impl Measured {
    /// What the places of the fields that `set` asks for take.
    fn places_for(&self, set: &SelectionSet) -> usize {
        places_for(set, &mut |fragment| {
            let known = self.fragments.get();
            known
                .and_then(|known| known.get(fragment))
                .map_or(0, |places| *places)
        })
    }
}

#[async_trait]
impl Extension for Measured {
    async fn parse_query(
        &self,
        ctx: &ExtensionContext<'_>,
        query: &str,
        variables: &Variables,
        next: NextParseQuery<'_>,
    ) -> ServerResult<ExecutableDocument> {
        let document = next.run(ctx, query, variables).await?;
        if let Some(size) = ctx.data_opt::<AnswerSize>() {
            self.fragments.get_or_init(|| {
                let mut known = HashMap::new();
                for name in document.fragments.keys() {
                    fragment_places(name, &document, &mut known);
                }
                known
            });
            // The answer's own fields: `resolve` sees each, but not the object
            // that they make up. One of the document's operations is to run.
            let operations = document.operations.iter();
            let places = operations.map(|(_, one)| self.places_for(&one.node.selection_set.node));
            size.grow(places.max().unwrap_or(0));
        }
        Ok(document)
    }

    async fn validation(
        &self,
        ctx: &ExtensionContext<'_>,
        next: NextValidation<'_>,
    ) -> Result<ValidationResult, Vec<ServerError>> {
        let checked = next.run(ctx).await;
        match ctx.data_opt::<AnswerSize>() {
            Some(size) => checked.map_err(|errors| size.first_of(errors)),
            None => checked,
        }
    }

    async fn execute(
        &self,
        ctx: &ExtensionContext<'_>,
        operation_name: Option<&str>,
        next: NextExecute<'_>,
    ) -> Answer {
        let answer = next.run(ctx, operation_name).await;
        match ctx.data_opt().and_then(AnswerSize::refused) {
            Some(why) => Answer::from_errors(vec![
                graphql_error(why.into()).into_server_error(Pos::default()),
            ]),
            None => answer,
        }
    }

    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        let Some(size) = ctx.data_opt::<AnswerSize>() else {
            return next.run(ctx, info).await;
        };
        if size.refused().is_some() && info.parent_type != "Mutation" {
            return Ok(Some(Value::Null));
        }
        let selected = &info.field.selection_set.node;
        let has_fields = !selected.items.is_empty();
        let is_an_item = matches!(info.path_node.segment, QueryPathSegment::Index(_));

        let under_way = size.under_way(self.places_for(selected));
        let resolved = next.run(ctx, info).await;
        drop(under_way);

        size.grow(match &resolved {
            Ok(Some(value)) if has_fields => places(value),
            // Its list counts it.
            Ok(Some(_)) if is_an_item => 0,
            Ok(Some(value)) => contents(value),
            Ok(None) => 0,
            Err(error) => failure(error),
        });
        resolved
    }
}

/// What the places of the fields that `set` asks for take, as [`places`] says
/// of the object that they make up, but not of those inside them. `fragment`
/// says it of a fragment.
fn places_for(set: &SelectionSet, fragment: &mut dyn FnMut(&Name) -> usize) -> usize {
    let places = |selection: &Positioned<Selection>| match &selection.node {
        Selection::Field(field) => PER_VALUE + field.node.response_key().node.len(),
        Selection::InlineFragment(inline) => places_for(&inline.node.selection_set.node, fragment),
        Selection::FragmentSpread(spread) => fragment(&spread.node.fragment_name.node),
    };
    set.items.iter().map(places).sum()
}

/// What [`places_for`] says of the fragment `name`. It goes to `known`, and so
/// does what it says of the fragments in that one.
fn fragment_places(
    name: &Name,
    document: &ExecutableDocument,
    known: &mut HashMap<Name, usize>,
) -> usize {
    if let Some(places) = known.get(name) {
        return *places;
    }
    let Some(fragment) = document.fragments.get(name) else {
        return 0;
    };
    // One that spreads itself never runs, but this must end for it too.
    known.insert(name.clone(), 0);
    let places = places_for(&fragment.node.selection_set.node, &mut |name| {
        fragment_places(name, document, known)
    });
    known.insert(name.clone(), places);
    places
}

/// What an object or a list takes beside what its values hold themselves,
/// which was counted as each came.
fn places(value: &Value) -> usize {
    match value {
        Value::Object(fields) => fields.keys().map(|name| PER_VALUE + name.len()).sum(),
        Value::List(items) => PER_VALUE * items.len(),
        _ => 0,
    }
}

/// What a value that has no fields to choose from, or a list of them, takes
/// beside its own place. It may be JSON of any shape.
fn contents(value: &Value) -> usize {
    let values: usize = match value {
        Value::Null | Value::Number(_) | Value::Boolean(_) => 0,
        Value::String(text) => text.len(),
        Value::Enum(name) => name.len(),
        Value::Binary(bytes) => bytes.len(),
        Value::List(items) => items.iter().map(contents).sum(),
        Value::Object(fields) => fields.values().map(contents).sum(),
    };
    places(value) + values
}

/// What the error of a field takes: its message, its path, which repeats the
/// name of each field that leads to it, and its codes.
fn failure(error: &ServerError) -> usize {
    let segment = |segment: &PathSegment| match segment {
        PathSegment::Field(name) => name.len(),
        PathSegment::Index(_) => 0,
    };
    4 * PER_VALUE + error.message.len() + error.path.iter().map(segment).sum::<usize>()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::atomic::{AtomicUsize, Ordering},
        task,
    };

    use async_graphql::{
        BatchRequest, BatchResponse, Context, EmptySubscription, Json, Object,
        Request as Operation, Schema,
    };
    use axum::{Router, body::to_bytes, middleware, routing::get};
    use http_body_util::BodyExt as _;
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

        async fn texts(&self) -> [&str; 2] {
            ["aa", "bbb"]
        }

        async fn json(&self, values: usize) -> Json<serde_json::Value> {
            Json(json!({ "values": vec!["x"; values] }))
        }

        async fn fails(&self) -> async_graphql::Result<i32> {
            Err("no".into())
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
    }

    struct Mutation;

    #[Object]
    impl Mutation {
        async fn write(&self, ctx: &Context<'_>, bytes: usize) -> String {
            count(ctx);
            "x".repeat(bytes)
        }
    }

    /// The answers to `queries`, sent in one request, and how many of the
    /// fields that count ran for them.
    async fn ask(size: &AnswerSize, queries: &[&str]) -> (Vec<Answer>, usize) {
        let schema = Schema::build(Query, Mutation, EmptySubscription)
            .extension(MeasuredAnswers)
            .finish();
        let runs = Runs::default();
        let batch = queries.iter().map(|query| Operation::new(*query));
        let batch = BatchRequest::Batch(batch.collect())
            .data(size.clone())
            .data(runs.clone());
        let BatchResponse::Batch(answers) = schema.execute_batch(batch).await else {
            unreachable!("it was a batch");
        };
        (answers, runs.0.load(Ordering::Relaxed))
    }

    async fn ask_one(size: &AnswerSize, query: &str) -> (Answer, usize) {
        let (mut answers, runs) = ask(size, &[query]).await;
        (answers.remove(0), runs)
    }

    fn adas() -> AnswerSize {
        AnswerSize::new(&LargeAnswers::default(), &ADA)
    }

    /// What the error says, beside its message, of an operation that has
    /// nothing but that.
    fn refusal(answer: &Answer) -> Option<serde_json::Value> {
        match answer.errors.as_slice() {
            [error] if answer.data == Value::Null => {
                Some(serde_json::to_value(&error.extensions).expect("it is JSON"))
            }
            _ => None,
        }
    }

    fn is_too_large(answer: &Answer) -> bool {
        refusal(answer).is_some_and(|error| error["reason"] == "graphql.answer_too_large")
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
            ("{ thing { texts } }", 4, "thingtextsaabbb"),
            ("{ thing { json(values: 3) } }", 6, "thingjsonvaluesxxx"),
            (
                "{ things { a: ready } }",
                201,
                &format!("things{}", "a".repeat(100)),
            ),
            // An error counts as four values, with the names in its path. What
            // failed is not in the answer, and nor is an object of nothing else.
            ("{ thing { a: fails } }", 5, "thingnothinga"),
        ] {
            let size = adas();
            ask_one(&size, query).await;
            assert_eq!(
                size.lock().bytes,
                values * PER_VALUE + text.len(),
                "{query}"
            );
        }
    }

    #[tokio::test]
    async fn an_answer_takes_so_much_at_most_whatever_makes_it_large() {
        let queries = |total: usize| {
            let long = |i| format!("{}{i}: ready ", "n".repeat(1000));
            let names = (0..total / 100 / (PER_VALUE + 1000)).map(long);
            let typenames = named(total, PER_VALUE, "__typename");
            [
                ("values", named(total, PER_VALUE, "ready")),
                ("names", names.collect()),
                ("text", named(total, 10_000, "text(bytes: 10000)")),
                ("JSON", named(total, 10 * PER_VALUE, "json(values: 10)")),
                ("errors", named(total, 4 * PER_VALUE, "fails")),
                ("types", typenames.clone()),
                // These take a twelfth of that once they are done.
                ("values that wait", named(total, UNDER_WAY, "waits")),
            ]
        };

        for (what, fields) in queries(MAX_ANSWER / 2) {
            let (answer, _) = ask_one(&adas(), &of_things(&fields)).await;
            assert_ne!(answer.data, Value::Null, "{what}");
        }
        for (what, fields) in queries(2 * MAX_ANSWER) {
            let (answer, _) = ask_one(&adas(), &of_things(&fields)).await;
            assert!(is_too_large(&answer), "{what}");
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
            (in_fragments, 100),
        ] {
            let (answer, ran) = ask_one(&adas(), &query).await;

            assert!(is_too_large(&answer));
            assert!(ran < all / 2, "{ran} of {all} ran");
        }
    }

    #[tokio::test]
    async fn a_value_counts_for_more_until_it_is_done() {
        let [ready, waited] = [adas(), adas()];

        ask_one(&ready, "{ things { a: ready } }").await;
        ask_one(&waited, "{ things { a: waits } }").await;

        let [ready, waited] = [ready.lock(), waited.lock()];
        assert!(waited.most > 100 * UNDER_WAY, "{} bytes", waited.most);
        assert_eq!(waited.bytes, ready.bytes);
    }

    #[tokio::test]
    async fn the_operations_of_a_request_share_what_it_may_take() {
        let most_of_it = of_things(&named(MAX_ANSWER * 2 / 3, PER_VALUE, "ready"));

        let (answers, _) = ask(&adas(), &[&most_of_it, &most_of_it]).await;

        assert_eq!(answers[0].errors, [], "the first is whole");
        assert!(is_too_large(&answers[1]));
    }

    #[tokio::test]
    async fn the_mutations_of_a_refused_answer_all_run() {
        let too_much = format!("a: write(bytes: {MAX_ANSWER})");
        let mutation = format!("mutation {{ {too_much} b: write(bytes: 1) c: write(bytes: 1) }}");

        let (answer, ran) = ask_one(&adas(), &mutation).await;

        assert!(is_too_large(&answer));
        assert_eq!(ran, 3);
    }

    #[tokio::test]
    async fn a_request_gets_a_hundred_errors_of_its_queries_at_most() {
        let wrong = |names: usize| of_things(&named(names * 100, 1, "wrong"));
        let said = |answer: &Answer| {
            let last = answer.errors.last().expect("there are some");
            (answer.errors.len(), last.message.clone())
        };
        let left_out = |n: usize| format!("{n} more errors, which are left out");

        let (answers, _) = ask(&adas(), &[&wrong(60), &wrong(60), &wrong(60)]).await;

        let first = said(&answers[0]);
        assert_eq!(first.0, 60);
        assert!(first.1.contains("wrong"), "{}", first.1);
        assert_eq!(said(&answers[1]), (41, left_out(20)));
        assert_eq!(said(&answers[2]), (1, left_out(60)));
    }

    /// Room for an answer of so many bytes, if there is.
    fn room(answers: &LargeAnswers, caller: &Actor, bytes: usize) -> Option<Room> {
        let mut room = answers.room(Who::is(caller));
        room.grow(bytes).is_ok().then_some(room)
    }

    #[test]
    fn a_caller_has_a_quarter_of_the_room_at_most() {
        let answers = LargeAnswers::default();
        let quarter = MOST_HELD / 4;
        let adas = [room(&answers, &ADA, quarter - 1), room(&answers, &ADA, 1)];
        assert!(adas.iter().all(Option::is_some));
        assert!(room(&answers, &ADA, 1).is_none());

        // What is left is for the others.
        let others = [&BOB, &CYD, &DAN].map(|caller| room(&answers, caller, quarter));
        assert!(others.iter().all(Option::is_some));
        assert!(room(&answers, &EVE, 1).is_none());

        drop(others);
        assert!(room(&answers, &EVE, quarter).is_some());
        assert!(room(&answers, &ADA, 1).is_none());
        drop(adas);
        assert!(room(&answers, &ADA, quarter).is_some());
        assert!(answers.taken().by_caller.is_empty());
    }

    /// A project's own route may send one.
    #[test]
    fn an_answer_may_be_larger_than_a_callers_share_if_it_is_their_only_one() {
        let answers = LargeAnswers::default();
        assert!(room(&answers, &ADA, MOST_HELD + 1).is_none());

        let adas = room(&answers, &ADA, MOST_HELD - 1);

        assert!(adas.is_some());
        assert!(room(&answers, &ADA, 1).is_none());
        assert!(room(&answers, &BOB, 1).is_some());
    }

    #[tokio::test]
    async fn an_operation_that_finds_no_room_is_told_when_to_try_again() {
        let answers = LargeAnswers::default();
        let _first = room(&answers, &ADA, MOST_HELD / SHARE).expect("it is free");
        let size = || AnswerSize::new(&answers, &ADA);

        let (small, _) = ask_one(&size(), "{ thing { text(bytes: 50000) } }").await;
        let (large, _) = ask_one(&size(), "{ thing { text(bytes: 70000) } }").await;

        assert_eq!(small.errors, []);
        let refusal = refusal(&large).expect("there is no room");
        assert_eq!(refusal["reason"], "request.at_capacity");
        assert_eq!(refusal["code"], "TOO_MANY_REQUESTS");
        assert_eq!(refusal["retryAfter"], 5);
    }

    fn hold(answers: &LargeAnswers, body: Body) -> Body {
        let held = answers.hold(Who::is(&ADA), body);
        held.expect("there is room")
    }

    /// hyper drops an answer's body once it has the last piece, and that one
    /// once it has written it.
    #[tokio::test]
    async fn an_answer_that_is_not_small_has_room_until_it_is_written() {
        for (bytes, takes) in [(SMALL, 0), (SMALL + 1, SMALL + 1)] {
            let answers = LargeAnswers::default();
            let mut body = hold(&answers, Body::from(vec![7; bytes]));
            assert_eq!(body.size_hint().exact(), Some(bytes as u64));
            assert!(!body.is_end_stream());

            let piece = body.frame().await.expect("a piece").expect("it is whole");
            assert!(body.is_end_stream());
            drop(body);
            assert_eq!(answers.taken().all, takes);

            assert_eq!(piece.into_data().expect("it is data"), vec![7; bytes]);
            assert_eq!(answers.taken().all, 0);
        }
    }

    /// The content of a file, say, whose size is known.
    struct Pieces(VecDeque<Poll<Vec<u8>>>);

    impl HttpBody for Pieces {
        type Data = Bytes;
        type Error = axum::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut task::Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
            let Some(next) = self.0.pop_front() else {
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
            SizeHint::with_exact(self.0.iter().map(len).sum())
        }
    }

    #[tokio::test]
    async fn of_an_answer_that_comes_in_pieces_only_what_is_there_has_room() {
        let piece = |byte| Poll::Ready(vec![byte; SMALL]);
        for (pieces, takes) in [
            ([piece(1), Poll::Pending, piece(2)], SMALL),
            ([Poll::Pending, piece(1), piece(2)], 0),
        ] {
            let answers = LargeAnswers::default();

            let body = hold(&answers, Body::new(Pieces(pieces.into())));

            assert_eq!(answers.taken().all, takes);
            assert_eq!(body.size_hint().exact(), Some(2 * SMALL as u64));
            let whole = to_bytes(body, usize::MAX).await.expect("it is whole");
            assert_eq!(whole, [vec![1; SMALL], vec![2; SMALL]].concat());
        }
    }

    #[tokio::test]
    async fn an_answer_that_finds_no_room_is_refused_and_logged_once_in_a_while() {
        let answers = LargeAnswers::default();
        let _adas = room(&answers, &ADA, MOST_HELD / SHARE).expect("it is free");
        let app = Router::new()
            .route("/small", get(async || vec![7; SMALL]))
            .route("/large", get(async || vec![7; SMALL + 1]))
            .layer(middleware::from_fn_with_state(
                answers.clone(),
                hold_large_answers,
            ));
        let get = async |path: &str, caller: Actor| {
            let request = Request::get(path).extension(caller).body(Body::empty());
            let answer = app.clone().oneshot(request.expect("a request")).await;
            answer.expect("it never fails")
        };
        let (log, _logged) = logged();

        for _ in 0..2 {
            let refused = get("/large", ADA).await;

            assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(refused.headers()[header::RETRY_AFTER], "5");
            assert!(refused.extensions().get::<Unlogged>().is_some());
            let body = to_bytes(refused.into_body(), usize::MAX).await;
            let problem: serde_json::Value =
                serde_json::from_slice(&body.expect("it is whole")).expect("it is JSON");
            assert_eq!(problem["code"], "request.at_capacity");
        }
        let log = log.text();
        assert_eq!(log.matches("was refused").count(), 1, "{log}");

        assert_eq!(get("/small", ADA).await.status(), StatusCode::OK);
        assert_eq!(get("/large", BOB).await.status(), StatusCode::OK);
    }
}
