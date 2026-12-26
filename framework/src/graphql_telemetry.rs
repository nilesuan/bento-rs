//! What each GraphQL operation leaves behind: a span inside its request's,
//! and its duration.
//!
//! The request's own say too little: a request may hold a batch of
//! operations, and answers 200 when they fail. So each operation has a span
//! named after its type, `query` or `mutation`, and a point in
//! `api.graphql.operation.duration`, and both say why one failed
//! (ADR 0111). Where they go is `platform::telemetry`'s business.
//!
//! Neither holds the query or its variables, in which callers send
//! passwords and tokens. That is why this is not async-graphql's own
//! `Tracing` extension, which records the query with the variables' values
//! in it.

use std::{
    any::TypeId,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use async_graphql::{
    Name, Request, Response, ServerError, ServerResult, Value,
    async_trait::async_trait,
    extensions::{
        Extension, ExtensionContext, ExtensionFactory, NextExecute, NextPrepareRequest,
        NextRequest, NextResolve, ResolveInfo,
    },
    parser::types::{ExecutableDocument, OperationDefinition, OperationType},
};
use opentelemetry::{
    KeyValue,
    metrics::{Histogram, Meter},
};
use tracing::{Instrument as _, Span, field::Empty};

use crate::observability::DURATION_BUCKETS;

/// Records each operation that the schema runs. Register it on the schema
/// before any other extension, so that it sees what they answer.
pub struct ObservedOperations {
    duration: Histogram<f64>,
}

impl ObservedOperations {
    pub fn new(meter: &Meter) -> Self {
        Self {
            duration: meter
                .f64_histogram("api.graphql.operation.duration")
                .with_unit("s")
                .with_description(
                    "Duration of GraphQL operations, by type, and by the code of the error of \
                     one that failed.",
                )
                .with_boundaries(DURATION_BUCKETS.to_vec())
                .build(),
        }
    }
}

impl ExtensionFactory for ObservedOperations {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(Observed {
            duration: self.duration.clone(),
            request: Span::current(),
            operation: OnceLock::new(),
            failed: AtomicBool::new(false),
        })
    }
}

/// Goes in the data of a request whose query does not parse, so that it is
/// not parsed once more to see what it asks for: async-graphql parses it
/// anyway, to say what is wrong with it.
pub struct DoesNotParse;

/// The extension that async-graphql makes for each operation.
struct Observed {
    duration: Histogram<f64>,
    /// The span of the request that holds the operation.
    request: Span,
    /// Set before the query is checked.
    operation: OnceLock<Operation>,
    /// Whether the server has failed it, as its spans then say.
    failed: AtomicBool,
}

impl Observed {
    /// Makes an error of the operation's span, and of its request's too,
    /// although the request answers 200: whoever counts the requests that
    /// failed by their spans counts it. Only the first of its fields to fail
    /// does so, since a text log keeps each value that a span's field was
    /// given, and writes them all on each of the span's lines.
    fn server_failed(&self) {
        if self.failed.swap(true, Ordering::Relaxed) {
            return;
        }
        let operation = self.operation.get().map(|operation| &operation.span);
        for span in operation.into_iter().chain([&self.request]) {
            span.record("otel.status_code", "ERROR");
        }
    }
}

#[async_trait]
impl Extension for Observed {
    async fn request(&self, ctx: &ExtensionContext<'_>, next: NextRequest<'_>) -> Response {
        let started = Instant::now();
        let response = next.run(ctx).await;
        let took = started.elapsed();

        let mut attributes = Vec::new();
        if let Some(ty) = self.operation.get().and_then(|operation| operation.ty) {
            attributes.push(KeyValue::new("graphql.operation.type", ty));
        }
        // One that `resolve` did not see: a nullable field's inner error, or
        // another extension's.
        if response.errors.iter().any(is_the_servers) {
            self.server_failed();
        }
        if let Some(code) = failure(&response.errors) {
            if let Some(Operation { span, .. }) = self.operation.get() {
                span.record("error.type", code);
            }
            attributes.push(KeyValue::new("error.type", code.to_owned()));
        }
        self.duration.record(took.as_secs_f64(), &attributes);
        response
    }

    async fn prepare_request(
        &self,
        ctx: &ExtensionContext<'_>,
        request: Request,
        next: NextPrepareRequest<'_>,
    ) -> ServerResult<Request> {
        let mut request = next.run(ctx, request).await?;
        self.operation.get_or_init(|| Operation::of(&mut request));
        Ok(request)
    }

    async fn execute(
        &self,
        ctx: &ExtensionContext<'_>,
        operation_name: Option<&str>,
        next: NextExecute<'_>,
    ) -> Response {
        let span = self
            .operation
            .get()
            .map_or_else(Span::current, |operation| operation.span.clone());
        next.run(ctx, operation_name).instrument(span).await
    }

    /// Runs a field, which is where the server fails an operation, and says
    /// so at once: nothing runs later for a request that is dropped, as when
    /// its caller leaves.
    async fn resolve(
        &self,
        ctx: &ExtensionContext<'_>,
        info: ResolveInfo<'_>,
        next: NextResolve<'_>,
    ) -> ServerResult<Option<Value>> {
        let result = next.run(ctx, info).await;
        if result.as_ref().is_err_and(is_the_servers) {
            self.server_failed();
        }
        result
    }
}

/// An operation: its span, and its type where its query can be read.
struct Operation {
    span: Span,
    ty: Option<&'static str>,
}

impl Operation {
    /// The operation that `request` asks for, whose span begins now.
    fn of(request: &mut Request) -> Self {
        let named = operation_of(request).map(|(_, name, operation)| {
            let ty = match operation.ty {
                OperationType::Query => "query",
                OperationType::Mutation => "mutation",
                OperationType::Subscription => "subscription",
            };
            (name, ty)
        });
        let (name, ty) = named.unzip();
        let span = tracing::info_span!(
            "operation",
            otel.name = ty.unwrap_or("GraphQL Operation"),
            // OpenTelemetry's convention for GraphQL says `server`, which
            // the request's span is already, and backends count requests by
            // their server spans.
            otel.kind = "internal",
            otel.status_code = Empty,
            graphql.operation.type = ty,
            graphql.operation.name = name.flatten().map(Name::as_str),
            error.type = Empty,
        );
        Self { span, ty }
    }
}

/// The operation of `request`'s document that async-graphql runs, with its
/// name: the one that the request names, or else the only one there is. `None`
/// where it refuses to choose, or the query does not parse.
pub fn operation_of(
    request: &mut Request,
) -> Option<(&ExecutableDocument, Option<&Name>, &OperationDefinition)> {
    // `read_operations` has parsed it, or found that it does not parse.
    if request.data.contains_key(&TypeId::of::<DoesNotParse>()) {
        return None;
    }
    let wanted = request.operation_name.clone();
    let document = request.parsed_query().ok()?;
    let mut operations = document.operations.iter();
    let (name, operation) = match wanted {
        Some(wanted) => {
            operations.find(|(name, _)| name.is_some_and(|name| *name.as_str() == *wanted))?
        }
        None if operations.len() == 1 => operations.next()?,
        None => return None,
    };
    Some((document, name, &operation.node))
}

/// Why an operation that answered `errors` failed, if it has any: the code
/// of its error, as `web::graphql_error` puts it in `extensions.reason`, or
/// `_OTHER`, OpenTelemetry's word for an error without a name, for one that
/// async-graphql makes, such as for a query that does not parse or asks for
/// a field that no type has. Its fields may fail apart: what the server failed
/// at counts before what the caller got wrong, or else the first error.
fn failure(errors: &[ServerError]) -> Option<&str> {
    let servers = errors.iter().find(|error| is_the_servers(error));
    let error = servers.or(errors.first())?;
    // The server may have had no room for it, or its caller asked for too much.
    let cause = is_left_out(error).then(|| extension(error, "cause"));
    let code = cause.flatten().or_else(|| extension(error, "reason"));
    Some(code.unwrap_or("_OTHER"))
}

/// Whether the server is what failed: over REST, a 5xx.
fn is_the_servers(error: &ServerError) -> bool {
    if is_left_out(error) {
        return extension(error, "cause") == Some("request.at_capacity");
    }
    let code = extension(error, "code");
    matches!(code, Some("INTERNAL_SERVER_ERROR" | "SERVICE_UNAVAILABLE"))
}

/// Whether its mutation ran, and only the answer to that is left out.
fn is_left_out(error: &ServerError) -> bool {
    extension(error, "code") == Some("ANSWER_LEFT_OUT")
}

/// The text that `error`'s extensions give `key`.
fn extension<'a>(error: &'a ServerError, key: &str) -> Option<&'a str> {
    match error.extensions.as_ref()?.get(key)? {
        Value::String(text) => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_graphql::{EmptySubscription, Error, ErrorExtensions as _, Object, Schema};
    use kernel::{Actor, AppError};
    use opentelemetry::{
        metrics::MeterProvider as _,
        trace::{SpanKind, Status, TracerProvider as _},
    };
    use opentelemetry_sdk::{
        metrics::{
            InMemoryMetricExporter, SdkMeterProvider,
            data::{AggregatedMetrics, MetricData, ResourceMetrics},
        },
        trace::{InMemorySpanExporter, SdkTracerProvider, SpanData},
    };
    use serde_json::json;
    use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt};
    use web::{CostlyCalls, graphql_error};

    use super::*;
    use crate::{
        InMemory,
        graphql::{build_schema_with, read_operations},
        testing::{Log, program},
    };

    /// A tracer, a meter and a log, down to `TRACE`, that keep what they
    /// are given.
    struct Kept {
        spans: InMemorySpanExporter,
        metrics: InMemoryMetricExporter,
        meters: SdkMeterProvider,
        log: Log,
        _subscriber: tracing::subscriber::DefaultGuard,
    }

    fn observed() -> Kept {
        let spans = InMemorySpanExporter::default();
        let tracer = SdkTracerProvider::builder()
            .with_simple_exporter(spans.clone())
            .build()
            .tracer("test");
        let log = Log::default();
        let lines = log.clone();
        let subscriber = tracing_subscriber::registry()
            .with(EnvFilter::new("trace"))
            .with(tracing_opentelemetry::layer().with_tracer(tracer))
            .with(
                fmt::layer()
                    .with_ansi(false)
                    .with_writer(move || lines.clone()),
            );
        let metrics = InMemoryMetricExporter::default();
        let meters = SdkMeterProvider::builder()
            .with_periodic_exporter(metrics.clone())
            .build();
        Kept {
            spans,
            metrics,
            meters,
            log,
            _subscriber: tracing::subscriber::set_default(subscriber),
        }
    }

    impl Kept {
        fn meter(&self) -> Meter {
            self.meters.meter("test")
        }

        /// The spans that have ended, but `request`'s.
        fn operations(&self) -> Vec<SpanData> {
            let mut spans = self.spans.get_finished_spans().unwrap();
            spans.retain(|span| span.name != "request");
            spans
        }

        fn operation(&self) -> SpanData {
            let mut operations = self.operations();
            assert_eq!(operations.len(), 1, "{operations:?}");
            operations.remove(0)
        }

        fn exported_metrics(&self) -> Vec<ResourceMetrics> {
            self.meters.force_flush().unwrap();
            self.metrics.get_finished_metrics().unwrap()
        }

        /// The request's span.
        fn request(&self) -> SpanData {
            let mut spans = self.spans.get_finished_spans().unwrap();
            spans.retain(|span| span.name == "request");
            assert_eq!(spans.len(), 1, "{spans:?}");
            spans.remove(0)
        }

        /// The points of `api.graphql.operation.duration`: their attributes,
        /// and how many operations each counted.
        fn durations(&self) -> Vec<(Vec<(String, String)>, u64)> {
            self.points()
                .into_iter()
                .map(|point| (point.attributes, point.count))
                .collect()
        }

        fn points(&self) -> Vec<Point> {
            let mut points = Vec::new();
            for resource in self.exported_metrics() {
                for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                    assert_eq!(metric.name(), "api.graphql.operation.duration");
                    assert_eq!(metric.unit(), "s");
                    let AggregatedMetrics::F64(MetricData::Histogram(histogram)) = metric.data()
                    else {
                        panic!("not a histogram: {metric:?}");
                    };
                    for point in histogram.data_points() {
                        assert!(point.bounds().eq(DURATION_BUCKETS), "{point:?}");
                        let mut attributes: Vec<_> = point
                            .attributes()
                            .map(|kv| (kv.key.to_string(), kv.value.to_string()))
                            .collect();
                        attributes.sort();
                        points.push(Point {
                            attributes,
                            count: point.count(),
                            seconds: point.sum(),
                        });
                    }
                }
            }
            points.sort_by(|a, b| a.attributes.cmp(&b.attributes));
            points
        }
    }

    /// The operations of one set of attributes: how many, and how long they
    /// took together.
    #[derive(Debug)]
    struct Point {
        attributes: Vec<(String, String)>,
        count: u64,
        seconds: f64,
    }

    fn attribute(span: &SpanData, key: &str) -> Option<String> {
        span.attributes
            .iter()
            .find(|attribute| attribute.key.as_str() == key)
            .map(|attribute| attribute.value.to_string())
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    struct Query;

    #[Object]
    impl Query {
        async fn found(&self) -> bool {
            true
        }

        async fn missing(&self) -> async_graphql::Result<Option<bool>> {
            Err(not_found())
        }

        async fn broken(&self) -> async_graphql::Result<Option<bool>> {
            Err(disk_full())
        }

        /// As one whose answer finds no room.
        async fn full(&self) -> async_graphql::Result<Option<bool>> {
            Err(no_answer("SERVICE_UNAVAILABLE", "request.at_capacity"))
        }

        /// As a mutation that ran, and whose answer is left out.
        async fn left_out(&self, cause: String) -> async_graphql::Result<Option<bool>> {
            let error = no_answer("ANSWER_LEFT_OUT", "graphql.answer_left_out");
            Err(error.extend_with(|_, more| more.set("cause", cause)))
        }

        /// What a project's own error calls its cause may be any text.
        async fn late(&self) -> async_graphql::Result<Option<bool>> {
            let error = no_answer("CONFLICT", "shop.late");
            Err(error.extend_with(|_, more| more.set("cause", "request.at_capacity")))
        }

        /// Fails too, but async-graphql answers `null` for it, and hands its
        /// error to the operation alone.
        async fn broken_inside(&self) -> Option<async_graphql::Result<bool>> {
            Some(Err(disk_full()))
        }

        async fn slow(&self) -> bool {
            tokio::time::sleep(Duration::from_millis(20)).await;
            true
        }

        async fn endless(&self) -> bool {
            std::future::pending().await
        }
    }

    struct Mutation;

    #[Object]
    impl Mutation {
        async fn remove(&self) -> async_graphql::Result<bool> {
            Err(not_found())
        }
    }

    /// As `large_answers` makes it.
    fn no_answer(code: &str, reason: &str) -> async_graphql::Error {
        Error::new("no room").extend_with(|_, more| {
            more.set("code", code);
            more.set("reason", reason);
        })
    }

    fn disk_full() -> async_graphql::Error {
        graphql_error(AppError::internal("the disk is full"))
    }

    fn not_found() -> async_graphql::Error {
        graphql_error(AppError::not_found("tests.not_found", "there is none"))
    }

    /// Runs `body`, as `POST /graphql` would, in a request's span.
    async fn run(observed: &Kept, body: serde_json::Value) {
        let schema = Schema::build(Query, Mutation, EmptySubscription)
            .extension(ObservedOperations::new(&observed.meter()))
            .finish();
        let operations = read_operations(body.to_string().as_bytes())
            .await
            .expect("a request that is read");
        // As `observability::trace` makes it.
        let request = tracing::info_span!("request", otel.status_code = Empty);
        schema.execute_batch(operations).instrument(request).await;
    }

    #[tokio::test]
    async fn each_operation_is_a_span_of_its_own_inside_its_requests() {
        let observed = observed();

        run(&observed, json!({ "query": "query Find { found }" })).await;

        let operation = observed.operation();
        assert_eq!(operation.name, "query");
        assert_eq!(operation.span_kind, SpanKind::Internal);
        assert_eq!(operation.status, Status::Unset);
        for (key, value) in [
            ("graphql.operation.type", Some("query")),
            ("graphql.operation.name", Some("Find")),
            ("error.type", None),
        ] {
            assert_eq!(attribute(&operation, key).as_deref(), value, "{key}");
        }
        assert_eq!(
            operation.parent_span_id,
            observed.request().span_context.span_id(),
            "it is the request's child"
        );
        assert_eq!(
            observed.durations(),
            [(pairs(&[("graphql.operation.type", "query")]), 1)],
            "the client chooses the operation's name, so it makes no series"
        );
    }

    #[tokio::test]
    async fn a_batch_of_two_is_two_spans() {
        let observed = observed();

        run(
            &observed,
            json!([{ "query": "{ found }" }, { "query": "mutation { remove }" }]),
        )
        .await;

        let operations = observed.operations();
        let mut names: Vec<_> = operations.iter().map(|span| &*span.name).collect();
        names.sort_unstable();
        assert_eq!(names, ["mutation", "query"]);
        for operation in &operations {
            assert_eq!(
                attribute(operation, "error.type").as_deref(),
                (operation.name == "mutation").then_some("tests.not_found"),
                "each says how it ended"
            );
        }
        assert_eq!(
            operations[0].parent_span_id, operations[1].parent_span_id,
            "neither is inside the other"
        );
        assert_eq!(
            observed.durations(),
            [
                (
                    pairs(&[
                        ("error.type", "tests.not_found"),
                        ("graphql.operation.type", "mutation"),
                    ]),
                    1
                ),
                (pairs(&[("graphql.operation.type", "query")]), 1),
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_operation_says_why_and_is_an_error_only_when_the_server_failed_it() {
        for (query, code, by_the_server) in [
            ("{ missing }", "tests.not_found", false),
            ("{ broken }", "internal", true),
            ("{ brokenInside }", "internal", true),
            ("{ full }", "request.at_capacity", true),
            (
                r#"{ leftOut(cause: "request.at_capacity") }"#,
                "request.at_capacity",
                true,
            ),
            (
                r#"{ leftOut(cause: "graphql.answer_too_large") }"#,
                "graphql.answer_too_large",
                false,
            ),
            ("{ late }", "shop.late", false),
            // What the caller got wrong does not hide what the server did.
            ("{ missing broken }", "internal", true),
            // async-graphql's own errors have no code.
            ("{ nothing }", "_OTHER", false),
        ] {
            let observed = observed();

            run(&observed, json!({ "query": query })).await;

            let operation = observed.operation();
            assert_eq!(operation.name, "query", "{query}");
            assert_eq!(
                attribute(&operation, "error.type").as_deref(),
                Some(code),
                "{query}"
            );
            for span in [&operation, &observed.request()] {
                assert_eq!(
                    matches!(span.status, Status::Error { .. }),
                    by_the_server,
                    "{query}: {:?}, of {}",
                    span.status,
                    span.name
                );
            }
            // What a resolver logs, it logs inside its operation.
            assert_eq!(
                operation
                    .events
                    .iter()
                    .any(|event| event.name == "internal error"),
                code == "internal",
                "{query}: {:?}",
                operation.events
            );
            assert_eq!(
                observed.durations(),
                [(
                    pairs(&[("error.type", code), ("graphql.operation.type", "query")]),
                    1
                )],
                "{query}"
            );
        }
    }

    /// A line of a text log holds each value that its spans were given, so a
    /// mark for each field would make the log grow with their square.
    #[tokio::test]
    async fn an_operation_is_marked_once_however_many_of_its_fields_fail() {
        let observed = observed();

        run(
            &observed,
            json!({ "query": "{ a: broken b: broken c: broken }" }),
        )
        .await;

        let log = observed.log.text();
        let marks = log
            .lines()
            .map(|line| line.matches("otel.status_code=\"ERROR\"").count());
        assert_eq!(marks.max(), Some(2), "its span's and its request's: {log}");
    }

    /// Whichever operation of the batch it is.
    #[tokio::test]
    async fn a_batch_that_the_server_failed_in_part_is_an_error_of_its_request() {
        for batch in [["{ broken }", "{ found }"], ["{ found }", "{ broken }"]] {
            let observed = observed();

            run(
                &observed,
                json!(batch.map(|query| json!({ "query": query }))),
            )
            .await;

            let failed = observed.operations().into_iter();
            let failed = failed.filter(|span| matches!(span.status, Status::Error { .. }));
            assert_eq!(failed.count(), 1, "{batch:?}");
            let status = observed.request().status;
            assert!(
                matches!(status, Status::Error { .. }),
                "{batch:?}: {status:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_duration_is_in_seconds() {
        let observed = observed();

        run(&observed, json!({ "query": "{ slow }" })).await;

        let points = observed.points();
        assert_eq!(points.len(), 1, "{points:?}");
        // It takes 20 ms or more, which would be 20 in any smaller unit.
        assert!((0.02..10.0).contains(&points[0].seconds), "{points:?}");
    }

    #[test]
    fn a_query_found_not_to_parse_is_not_parsed_again() {
        // This one does parse: its type would show that it was.
        let mut request = Request::new("{ found }").data(DoesNotParse);

        assert_eq!(Operation::of(&mut request).ty, None);
    }

    #[tokio::test]
    async fn the_operation_that_runs_names_the_span() {
        let two = "query First { found } mutation Second { remove }";
        for (query, wanted, name, operation_name) in [
            (two, Some("Second"), "mutation", Some("Second")),
            (two, Some("First"), "query", Some("First")),
            // async-graphql runs none of these.
            (two, None, "GraphQL Operation", None),
            (two, Some("Third"), "GraphQL Operation", None),
            ("{ found", None, "GraphQL Operation", None),
        ] {
            let observed = observed();

            run(
                &observed,
                json!({ "query": query, "operationName": wanted }),
            )
            .await;

            let case = format!("{query}, {wanted:?}");
            let operation = observed.operation();
            assert_eq!(operation.name, name, "{case}");
            assert_eq!(
                attribute(&operation, "graphql.operation.name").as_deref(),
                operation_name,
                "{case}"
            );
            let ty = attribute(&operation, "graphql.operation.type");
            assert_eq!(ty.is_some(), operation_name.is_some(), "{case}");
            let durations = observed.durations();
            assert_eq!(durations.len(), 1, "{case}: {durations:?}");
            assert_eq!(
                durations[0]
                    .0
                    .iter()
                    .any(|(key, _)| key == "graphql.operation.type"),
                ty.is_some(),
                "{case}: {durations:?}"
            );
        }
    }

    /// By its request's timeout, whose 503 counts it, or by a caller that
    /// leaves, whom nothing answers. What the server failed at before that
    /// still shows.
    #[tokio::test]
    async fn an_operation_cut_short_ends_its_span_and_is_not_measured() {
        for (query, failed) in [("{ endless }", false), ("{ broken endless }", true)] {
            let observed = observed();

            let run = run(&observed, json!({ "query": query }));
            let cut_short = tokio::time::timeout(Duration::from_millis(10), run).await;

            assert!(cut_short.is_err(), "{query}");
            let operation = observed.operation();
            assert_eq!(operation.name, "query", "{query}");
            for span in [&operation, &observed.request()] {
                assert_eq!(
                    matches!(span.status, Status::Error { .. }),
                    failed,
                    "{query}: {:?}, of {}",
                    span.status,
                    span.name
                );
            }
            assert_eq!(observed.durations(), [], "{query}");
        }
    }

    /// Whether they are written in the query or sent as its variables,
    /// whether or not the query parses, and down to `TRACE`.
    #[tokio::test]
    async fn nothing_recorded_of_a_sign_in_holds_its_password_or_address() {
        const PASSWORD: &str = "correct horse battery staple";
        const EMAIL: &str = "ada@example.com";
        let observed = observed();
        let program = program().build();
        let modules = program.in_memory(InMemory::default()).await;
        let modules = modules.expect("the modules start");
        let schema = build_schema_with(&modules, true, &observed.meter());
        let account = json!({ "email": EMAIL, "password": PASSWORD });
        let written_out =
            format!(r#"mutation {{ signIn(input: {{ email: "{EMAIL}", password: "{PASSWORD}" }})"#);

        for body in [
            json!({
                "query": "mutation($input: SignUpInput!) { signUp(input: $input) { userId } }",
                "variables": { "input": { "email": EMAIL, "name": "Ada", "password": PASSWORD } },
            }),
            json!({
                "query": "mutation SignIn($input: SignInInput!) { signIn(input: $input) { userId } }",
                "variables": { "input": account },
            }),
            json!({ "query": format!("{written_out} {{ userId }} }}") }),
            // Cut off: the answer says where, and quotes the line.
            json!({ "query": written_out }),
        ] {
            let operations = read_operations(body.to_string().as_bytes()).await.unwrap();
            let response = schema
                .execute_batch(
                    operations
                        .data(Actor::anonymous())
                        .data(CostlyCalls::default()),
                )
                .await;
            let cut_off = body["query"] == written_out;
            assert_eq!(response.is_ok(), !cut_off, "an operation of the account");
        }

        // The task that queues the sign-up's email holds its span until then.
        modules.queue.settled().await;
        assert_eq!(observed.operations().len(), 4);
        assert_eq!(
            observed.durations(),
            [
                (pairs(&[("error.type", "_OTHER")]), 1),
                (pairs(&[("graphql.operation.type", "mutation")]), 3),
            ]
        );
        for (what, recorded) in [
            ("spans", format!("{:?}", observed.operations())),
            ("metrics", format!("{:?}", observed.exported_metrics())),
            ("log lines", observed.log.text()),
        ] {
            assert!(!recorded.is_empty(), "no {what}");
            // Neither is printed: a test's output is a log too.
            assert!(!recorded.contains(PASSWORD), "the {what} hold the password");
            assert!(!recorded.contains(EMAIL), "the {what} hold the address");
        }
    }
}
