//! What each request leaves behind: its span, its metrics, its error
//! reports and, when the server fails it, a warning in the log. Where they
//! go is `platform::telemetry`'s business, and configuration's.
//!
//! Spans and metrics follow OpenTelemetry's semantic conventions for HTTP
//! servers, which every backend reads: spans are named after the route
//! (`GET /api/v1/orders/{id}`), never the path, so that an endpoint's
//! requests group together, and the path is recorded without its query,
//! which may carry what should not be kept.

use std::time::{Duration, Instant};

use axum::{
    extract::{MatchedPath, Request, State},
    http::{Method, StatusCode},
    middleware::Next,
    response::Response,
};
use opentelemetry::{
    KeyValue,
    metrics::{Histogram, Meter},
};
use platform::telemetry;
use tower_http::{
    classify::{ServerErrorsAsFailures, SharedClassifier},
    trace::{DefaultOnBodyChunk, DefaultOnEos, DefaultOnRequest, DefaultOnResponse, TraceLayer},
};
use tracing::{Span, field::Empty};

/// Opens each request's span, which stays open until the response's body
/// has been sent. Its `DEBUG` events log each request, as before; the
/// failures of the server are left to [`observe`], which knows whose
/// error report they belong to.
pub type Trace = TraceLayer<
    SharedClassifier<ServerErrorsAsFailures>,
    fn(&Request) -> Span,
    DefaultOnRequest,
    DefaultOnResponse,
    DefaultOnBodyChunk,
    DefaultOnEos,
    (),
>;

pub fn trace() -> Trace {
    TraceLayer::new_for_http()
        .make_span_with(span as fn(&Request) -> Span)
        .on_failure(())
}

/// A request's span. It continues the trace of the caller, if the caller
/// names one (`traceparent`), and carries the trace's id, so that the log
/// lines written during the request name it.
fn span(request: &Request) -> Span {
    let method = method(request.method());
    let route = route(request);
    let span = tracing::info_span!(
        "request",
        otel.name = %name(method, route),
        otel.kind = "server",
        otel.status_code = Empty,
        http.request.method = method,
        http.route = route,
        http.response.status_code = Empty,
        url.path = request.uri().path(),
        url.scheme = "http",
        error.type = Empty,
        request_id = request_id(request),
        trace_id = Empty,
    );
    telemetry::continue_trace(&span, |name| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
    });
    if let Some(trace_id) = telemetry::trace_id(&span) {
        span.record("trace_id", trace_id);
    }
    span
}

/// The buckets of `http.server.request.duration`, in seconds, as the
/// semantic conventions advise. A GraphQL operation's duration is part of its
/// request's, and has the same.
pub const DURATION_BUCKETS: [f64; 14] = [
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
];

/// The metrics of every request.
#[derive(Clone)]
pub struct HttpMetrics {
    duration: Histogram<f64>,
}

impl HttpMetrics {
    pub fn new(meter: &Meter) -> Self {
        Self {
            duration: meter
                .f64_histogram("http.server.request.duration")
                .with_unit("s")
                .with_description("Duration of HTTP server requests.")
                .with_boundaries(DURATION_BUCKETS.to_vec())
                .build(),
        }
    }

    fn record(
        &self,
        method: &'static str,
        route: Option<&str>,
        status: StatusCode,
        took: Duration,
    ) {
        let mut attributes = vec![
            KeyValue::new("http.request.method", method),
            KeyValue::new("url.scheme", "http"),
            KeyValue::new("http.response.status_code", i64::from(status.as_u16())),
        ];
        if let Some(route) = route {
            attributes.push(KeyValue::new("http.route", route.to_owned()));
        }
        if status.is_server_error() {
            attributes.push(KeyValue::new("error.type", status.as_str().to_owned()));
        }
        self.duration.record(took.as_secs_f64(), &attributes);
    }
}

/// On the response of a request that the server failed, when another that
/// failed as it did was logged a moment before: [`observe`] leaves it out of
/// the log, but not out of its span and the metrics. For a failure that
/// callers can cause as often as they send requests, so that they do not
/// decide how much is logged. Whatever sets it leaves the cause out too.
#[derive(Debug, Clone, Copy)]
pub struct Unlogged;

/// Middleware, inside the span that [`trace`] opens and outside the
/// timeout, so that it sees the timeout's 503s: runs the request with
/// error reports of its own, then records how it ended on its span and
/// in the metrics. A response the server failed, a 5xx, marks the span
/// as an error and is logged at `WARN`, unless it is [`Unlogged`]. What
/// caused it, such as an internal error, is logged at `ERROR` where it
/// happened.
pub async fn observe(State(metrics): State<HttpMetrics>, request: Request, next: Next) -> Response {
    let started = Instant::now();
    let method = method(request.method());
    let route = route(&request).map(str::to_owned);
    let request_id = request_id(&request).to_owned();
    let span = Span::current();
    let name = name(method, route.as_deref());

    telemetry::report_errors(&name, &[("request_id", &request_id)], &span, async {
        let response = next.run(request).await;
        let status = response.status();
        let took = started.elapsed();
        // Signed, since `tracing-opentelemetry` exports an unsigned number
        // as text.
        span.record("http.response.status_code", i64::from(status.as_u16()));
        if status.is_server_error() {
            span.record("otel.status_code", "ERROR");
            span.record("error.type", status.as_str());
            if response.extensions().get::<Unlogged>().is_none() {
                tracing::warn!(
                    status = status.as_u16(),
                    latency_ms = took.as_secs_f64() * 1000.0,
                    "the request failed"
                );
            }
        }
        metrics.record(method, route.as_deref(), status, took);
        response
    })
    .await
}

/// The methods that the conventions name. Others are `_OTHER`, so that
/// clients cannot make up names without end.
const METHODS: [Method; 9] = [
    Method::GET,
    Method::HEAD,
    Method::POST,
    Method::PUT,
    Method::DELETE,
    Method::CONNECT,
    Method::OPTIONS,
    Method::TRACE,
    Method::PATCH,
];

fn method(method: &Method) -> &'static str {
    METHODS
        .iter()
        .find(|known| *known == method)
        .map_or("_OTHER", Method::as_str)
}

/// The route that matched, such as `/api/v1/orders/{id}`; `None` when none
/// did.
fn route(request: &Request) -> Option<&str> {
    request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
}

/// `GET /api/v1/orders/{id}`, as the conventions name a request's span:
/// only the method when no route matched, and `HTTP` for a method that
/// is not a standard one.
fn name(method: &str, route: Option<&str>) -> String {
    let method = if method == "_OTHER" { "HTTP" } else { method };
    match route {
        Some(route) => format!("{method} {route}"),
        None => method.to_owned(),
    }
}

/// Set by the outermost middleware, so every request has one.
fn request_id(request: &Request) -> &str {
    request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

/// Sets the propagators that `OTEL_PROPAGATORS` names by default. They are the
/// whole process's, so every test that needs some sets these.
#[cfg(test)]
pub(crate) fn propagate_by_default() {
    use opentelemetry::propagation::TextMapCompositePropagator;
    use opentelemetry_sdk::propagation::{BaggagePropagator, TraceContextPropagator};

    opentelemetry::global::set_text_map_propagator(TextMapCompositePropagator::new(vec![
        Box::new(TraceContextPropagator::new()),
        Box::new(BaggagePropagator::new()),
    ]));
}

#[cfg(test)]
mod tests {
    use axum::{Extension, Router, body::Body, middleware, routing::get};
    use opentelemetry::{
        metrics::MeterProvider as _,
        trace::{SpanKind, Status, TracerProvider as _},
    };
    use opentelemetry_sdk::{
        metrics::{
            InMemoryMetricExporter, SdkMeterProvider,
            data::{AggregatedMetrics, MetricData},
        },
        trace::{InMemorySpanExporter, SdkTracerProvider, SpanData},
    };
    use tower::{ServiceBuilder, ServiceExt};
    use tower_http::request_id::{MakeRequestUuid, SetRequestIdLayer};
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    /// A caller's trace, as W3C Trace Context writes it.
    const TRACEPARENT: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

    /// A router with this module's middleware, as `App::router` stacks it,
    /// with a tracer and a meter that keep what they record.
    struct Observed {
        router: Router,
        spans: InMemorySpanExporter,
        metrics: InMemoryMetricExporter,
        meter_provider: SdkMeterProvider,
        _subscriber: tracing::subscriber::DefaultGuard,
    }

    fn observed() -> Observed {
        propagate_by_default();
        let spans = InMemorySpanExporter::default();
        let tracer = SdkTracerProvider::builder()
            .with_simple_exporter(spans.clone())
            .build()
            .tracer("test");
        let subscriber = tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new("info"))
            .with(tracing_opentelemetry::layer().with_tracer(tracer));
        let metrics = InMemoryMetricExporter::default();
        let meter_provider = SdkMeterProvider::builder()
            .with_periodic_exporter(metrics.clone())
            .build();

        let router = Router::new()
            .route("/orders/{id}", get(|| async { "an order" }))
            .route("/fail", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
            .route(
                "/fail-again",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, Extension(Unlogged)) }),
            )
            .layer(
                ServiceBuilder::new()
                    .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
                    .layer(trace())
                    .layer(middleware::from_fn_with_state(
                        HttpMetrics::new(&meter_provider.meter("test")),
                        observe,
                    )),
            );
        Observed {
            router,
            spans,
            metrics,
            meter_provider,
            _subscriber: tracing::subscriber::set_default(subscriber),
        }
    }

    impl Observed {
        async fn call(&self, method: &str, uri: &str, headers: &[(&str, &str)]) -> StatusCode {
            let mut request = Request::builder().method(method).uri(uri);
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            let response = self
                .router
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            // The span ends with the response's body.
            response.status()
        }

        fn span(&self) -> SpanData {
            let mut spans = self.spans.get_finished_spans().unwrap();
            assert_eq!(spans.len(), 1, "{spans:?}");
            spans.remove(0)
        }

        /// `http.server.request.duration`'s data points: their attributes,
        /// and how many requests each counted.
        fn durations(&self) -> Vec<(Vec<(String, String)>, u64)> {
            self.meter_provider.force_flush().unwrap();
            let mut points = Vec::new();
            for resource in self.metrics.get_finished_metrics().unwrap() {
                for scope in resource.scope_metrics() {
                    for metric in scope.metrics() {
                        assert_eq!(metric.name(), "http.server.request.duration");
                        assert_eq!(metric.unit(), "s");
                        let AggregatedMetrics::F64(MetricData::Histogram(histogram)) =
                            metric.data()
                        else {
                            panic!("not a histogram: {metric:?}");
                        };
                        for point in histogram.data_points() {
                            let mut attributes: Vec<_> = point
                                .attributes()
                                .map(|kv| (kv.key.to_string(), kv.value.to_string()))
                                .collect();
                            attributes.sort();
                            points.push((attributes, point.count()));
                        }
                    }
                }
            }
            points
        }
    }

    fn attribute(span: &SpanData, key: &str) -> Option<String> {
        span.attributes
            .iter()
            .find(|attribute| attribute.key.as_str() == key)
            .map(|attribute| attribute.value.to_string())
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut pairs: Vec<_> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        pairs.sort();
        pairs
    }

    #[tokio::test]
    async fn a_request_is_a_server_span_named_after_its_route() {
        let observed = observed();

        let status = observed
            .call(
                "GET",
                "/orders/42?token=s3cr3t",
                &[("traceparent", TRACEPARENT)],
            )
            .await;

        assert_eq!(status, StatusCode::OK);
        let span = observed.span();
        assert_eq!(span.name, "GET /orders/{id}");
        assert_eq!(span.span_kind, SpanKind::Server);
        assert_eq!(span.status, Status::Unset);
        for (key, value) in [
            ("http.request.method", "GET"),
            ("http.route", "/orders/{id}"),
            ("url.path", "/orders/42"),
            ("url.scheme", "http"),
            ("http.response.status_code", "200"),
        ] {
            assert_eq!(attribute(&span, key).as_deref(), Some(value), "{key}");
        }
        assert!(
            span.attributes
                .iter()
                .all(|attribute| !attribute.value.to_string().contains("s3cr3t")),
            "the query is left out: {:?}",
            span.attributes
        );
        assert!(attribute(&span, "request_id").is_some_and(|id| !id.is_empty()));

        assert_eq!(
            span.span_context.trace_id().to_string(),
            "0af7651916cd43dd8448eb211c80319c",
            "it continues the caller's trace"
        );
        assert_eq!(span.parent_span_id.to_string(), "b7ad6b7169203331");
        assert_eq!(
            attribute(&span, "trace_id").as_deref(),
            Some("0af7651916cd43dd8448eb211c80319c"),
            "the log lines of the request name it"
        );
    }

    /// Whether or not it is logged: what is left out of the log is counted
    /// (`rate_limits.rs` shows what is).
    #[tokio::test]
    async fn a_request_the_server_fails_is_an_error() {
        for route in ["/fail", "/fail-again"] {
            let observed = observed();

            let status = observed.call("GET", route, &[]).await;

            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            let span = observed.span();
            assert!(
                matches!(span.status, Status::Error { .. }),
                "{:?}",
                span.status
            );
            assert_eq!(attribute(&span, "error.type").as_deref(), Some("500"));
            assert_eq!(
                observed.durations(),
                [(
                    pairs(&[
                        ("error.type", "500"),
                        ("http.request.method", "GET"),
                        ("http.response.status_code", "500"),
                        ("http.route", route),
                        ("url.scheme", "http"),
                    ]),
                    1
                )]
            );
        }
    }

    #[tokio::test]
    async fn requests_are_measured_by_route_never_by_path() {
        let observed = observed();

        for id in [1, 2, 3] {
            observed.call("GET", &format!("/orders/{id}"), &[]).await;
        }
        observed.call("GET", "/nowhere", &[]).await;
        observed.call("BREW", "/orders/4", &[]).await;

        let mut durations = observed.durations();
        durations.sort();
        assert_eq!(
            durations,
            [
                (
                    pairs(&[
                        ("http.request.method", "GET"),
                        ("http.response.status_code", "200"),
                        ("http.route", "/orders/{id}"),
                        ("url.scheme", "http"),
                    ]),
                    3
                ),
                (
                    pairs(&[
                        ("http.request.method", "GET"),
                        ("http.response.status_code", "404"),
                        ("url.scheme", "http"),
                    ]),
                    1
                ),
                (
                    pairs(&[
                        ("http.request.method", "_OTHER"),
                        ("http.response.status_code", "405"),
                        ("http.route", "/orders/{id}"),
                        ("url.scheme", "http"),
                    ]),
                    1
                ),
            ]
        );
    }

    #[test]
    fn spans_are_named_as_the_conventions_say() {
        assert_eq!(name("GET", Some("/orders/{id}")), "GET /orders/{id}");
        assert_eq!(name("GET", None), "GET");
        assert_eq!(name("_OTHER", Some("/orders/{id}")), "HTTP /orders/{id}");
        assert_eq!(method(&Method::PATCH), "PATCH");
        assert_eq!(method(&Method::from_bytes(b"BREW").unwrap()), "_OTHER");
    }
}
