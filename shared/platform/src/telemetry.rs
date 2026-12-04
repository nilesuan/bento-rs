//! Logs, traces, metrics and error reports.
//!
//! Code records what happens through `tracing`, events and spans, and
//! records metrics through the OpenTelemetry API
//! (`opentelemetry::global::meter`). It never names a backend: [`init`]
//! sends what it records where [`TelemetryConfig`] says.
//!
//! - **stdout** gets the log, as `LOG_FORMAT` says.
//! - **OpenTelemetry**, once an endpoint is set, exports spans as traces,
//!   events as logs, and the metrics, over OTLP/HTTP: to a collector or an
//!   agent, or straight to a backend that takes OTLP.
//! - **Sentry**, once `SENTRY_DSN` is set, turns events at `ERROR`, and
//!   panics, into issues, with the `INFO` and `WARN` events before them as
//!   their breadcrumbs.
//!
//! `RUST_LOG` filters what each of them gets. Every request is traced by
//! the server's middleware, which also calls [`continue_trace`],
//! [`trace_id`] and [`report_errors`].

use std::{future::Future, marker::PhantomData, sync::Arc, time::Duration};

use opentelemetry::{
    KeyValue, global,
    propagation::{Extractor, Injector, TextMapCompositePropagator, TextMapPropagator},
    trace::{TraceContextExt, TracerProvider as _},
};
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::{LogExporter, MetricExporter, Protocol, SpanExporter, WithExportConfig};
use opentelemetry_sdk::{
    Resource,
    logs::SdkLoggerProvider,
    metrics::SdkMeterProvider,
    propagation::{BaggagePropagator, TraceContextPropagator},
    resource::{EnvResourceDetector, ResourceDetector, TelemetryResourceDetector},
    trace::SdkTracerProvider,
};
use sentry::{Hub, SentryFutureExt, integrations::tracing as sentry_tracing};
use tracing::{Level, Metadata, Span};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::{
    EnvFilter, Layer, Registry,
    filter::{ParseError, filter_fn},
    fmt,
    layer::{Layered, SubscriberExt},
    util::{SubscriberInitExt, TryInitError},
};

use crate::config::{LogConfig, LogFormat, OtelConfig, Propagators, SentryConfig, TelemetryConfig};

#[derive(Debug, thiserror::Error)]
pub enum TelemetryError {
    #[error("invalid log filter: {0}")]
    Filter(#[from] ParseError),
    #[error("could not install the tracing subscriber: {0}")]
    Init(#[from] TryInitError),
    #[error("could not set up the OTLP exporter for {signal}: {source}")]
    Exporter {
        signal: &'static str,
        source: opentelemetry_otlp::ExporterBuildError,
    },
    /// The DSN is not repeated: it lets anyone send events to the project.
    #[error("SENTRY_DSN is not a DSN")]
    SentryDsn,
}

/// The program that telemetry comes from.
#[derive(Debug, Clone, Copy)]
pub struct Service {
    /// The binary's name, such as `bento`: OpenTelemetry's `service.name`
    /// unless `OTEL_SERVICE_NAME` says otherwise, and with the version,
    /// Sentry's release (`bento@0.1.0`) unless `SENTRY_RELEASE` does.
    pub name: &'static str,
    pub version: &'static str,
}

/// How long stopping waits for each exporter to send what it holds.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Keeps telemetry flowing. Dropping it sends what the exporters still
/// hold, then stops them: keep it until the process ends.
#[must_use = "dropping it stops the exporters"]
pub struct Telemetry {
    providers: Providers,
    sentry: Option<sentry::ClientInitGuard>,
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        // Logs last, so that a failure to send the rest is still exported.
        if let Some(tracer) = self.providers.tracer.take()
            && let Err(err) = tracer.shutdown_with_timeout(SHUTDOWN_TIMEOUT)
        {
            tracing::warn!(error = %err, "could not send the last traces");
        }
        if let Some(meter) = self.providers.meter.take()
            && let Err(err) = meter.shutdown_with_timeout(SHUTDOWN_TIMEOUT)
        {
            tracing::warn!(error = %err, "could not send the last metrics");
        }
        if let Some(logger) = self.providers.logger.take()
            && let Err(err) = logger.shutdown_with_timeout(SHUTDOWN_TIMEOUT)
        {
            tracing::warn!(error = %err, "could not send the last logs");
        }
        // Sentry's guard sends the last events as it drops.
        self.sentry.take();
    }
}

/// Installs the global tracing subscriber and, when they are configured,
/// the OpenTelemetry exporters and Sentry. Call it once, at startup, before
/// the async runtime starts, and keep what it returns until the process
/// ends.
pub fn init(
    log: &LogConfig,
    config: &TelemetryConfig,
    service: Service,
) -> Result<Telemetry, TelemetryError> {
    let filter = EnvFilter::try_new(&log.filter)?;
    let sentry = config
        .sentry
        .as_ref()
        .map(|sentry| start_sentry(sentry, service))
        .transpose()?;
    let providers = match &config.otel {
        Some(otel) => Providers::otlp(otel, service)?,
        None => Providers::default(),
    };

    let mut layers = vec![stdout(log.format)];
    layers.extend(export_layers(&providers, sentry.is_some(), service));
    tracing_subscriber::registry()
        .with(filter)
        .with(layers)
        .try_init()?;

    if let Some(otel) = &config.otel {
        global::set_text_map_propagator(propagator(otel.propagators));
        if let Some(meter) = &providers.meter {
            global::set_meter_provider(meter.clone());
        }
        tracing::info!(
            traces = otel.traces,
            metrics = otel.metrics,
            logs = otel.logs,
            "exporting telemetry over OTLP"
        );
    }
    if sentry.is_some() {
        tracing::info!("reporting errors to Sentry");
    }
    Ok(Telemetry { providers, sentry })
}

/// Makes `span`, a request's, part of the trace that the caller started,
/// if the caller names one: `header` reads the request's headers, those
/// that `OTEL_PROPAGATORS` names (`traceparent`, `tracestate` and
/// `baggage` by default). Call it before the span is first entered.
pub fn continue_trace<'h>(span: &Span, header: impl Fn(&str) -> Option<&'h str>) {
    let headers = Headers(header, PhantomData);
    let parent = global::get_text_map_propagator(|propagator| propagator.extract(&headers));
    // It fails only when traces are not exported or the span is filtered
    // out, and then there is no trace to continue.
    let _ = span.set_parent(parent);
}

/// What it takes to link to `span` later: the headers that
/// `OTEL_PROPAGATORS` names, as a request to another service would carry
/// them. Empty while traces are not exported. A queued job keeps them, so
/// that each of its tries can link to the trace that queued it.
pub fn trace_headers(span: &Span) -> Vec<(String, String)> {
    let context = span.context();
    let mut headers = Injected::default();
    global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&context, &mut headers);
    });
    headers.0
}

/// Links `span` to the trace that `header` names, as [`trace_headers`]
/// wrote them. Unlike [`continue_trace`], the span starts a trace of its
/// own, which points to the other: for work done later on another trace's
/// behalf, such as a job's try, which would otherwise stretch that trace
/// over the hours of its retries. Call it before the span is first
/// entered.
pub fn link_trace<'h>(span: &Span, header: impl Fn(&str) -> Option<&'h str>) {
    let headers = Headers(header, PhantomData);
    let context = global::get_text_map_propagator(|propagator| propagator.extract(&headers));
    let linked = context.span().span_context().clone();
    if linked.is_valid() {
        span.add_link(linked);
    }
}

/// The trace that `span` belongs to, as 32 hexadecimal digits, for the log
/// to name. `None` while traces are not exported.
pub fn trace_id(span: &Span) -> Option<String> {
    let context = span.context();
    let span_context = context.span().span_context().clone();
    span_context
        .is_valid()
        .then(|| span_context.trace_id().to_string())
}

/// Runs `future`, the handling of one request, with error reports of its
/// own. What it logs at `ERROR` reaches Sentry as `name`, such as
/// `GET /api/v1/orders/{id}`, with `tags` and the trace of `span`, and only
/// with its own breadcrumbs, not those of the requests that run beside it.
/// Without Sentry, it only runs `future`.
pub fn report_errors<F: Future>(
    name: &str,
    tags: &[(&str, &str)],
    span: &Span,
    future: F,
) -> impl Future<Output = F::Output> {
    let hub = Arc::new(Hub::new_from_top(Hub::current()));
    if hub.client().is_some() {
        let context = span.context();
        let trace = context.span().span_context().clone();
        hub.configure_scope(|scope| {
            scope.set_transaction(Some(name));
            for (key, value) in tags {
                scope.set_tag(key, value);
            }
            if trace.is_valid() {
                scope.set_context(
                    "trace",
                    sentry::protocol::TraceContext {
                        trace_id: trace.trace_id().to_bytes().into(),
                        span_id: trace.span_id().to_bytes().into(),
                        ..Default::default()
                    },
                );
            }
        });
    }
    future.bind_hub(hub)
}

/// The OpenTelemetry providers, each with its exporter: one for each signal
/// that is exported.
#[derive(Default)]
struct Providers {
    tracer: Option<SdkTracerProvider>,
    meter: Option<SdkMeterProvider>,
    logger: Option<SdkLoggerProvider>,
}

impl Providers {
    /// Over OTLP/HTTP with protobuf, for the signals that `otel` exports.
    /// The exporters read where to, and how, from the `OTEL_EXPORTER_OTLP_*`
    /// variables; they batch on threads of their own, so they need no
    /// async runtime.
    fn otlp(otel: &OtelConfig, service: Service) -> Result<Self, TelemetryError> {
        let resource = resource(otel.service_name.as_deref(), service);
        let failed = |signal| move |source| TelemetryError::Exporter { signal, source };
        let mut providers = Self::default();
        if otel.traces {
            let exporter = SpanExporter::builder()
                .with_http()
                .with_protocol(Protocol::HttpBinary)
                .build()
                .map_err(failed("traces"))?;
            providers.tracer = Some(
                SdkTracerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_resource(resource.clone())
                    .build(),
            );
        }
        if otel.metrics {
            let exporter = MetricExporter::builder()
                .with_http()
                .with_protocol(Protocol::HttpBinary)
                .build()
                .map_err(failed("metrics"))?;
            providers.meter = Some(
                SdkMeterProvider::builder()
                    .with_periodic_exporter(exporter)
                    .with_resource(resource.clone())
                    .build(),
            );
        }
        if otel.logs {
            let exporter = LogExporter::builder()
                .with_http()
                .with_protocol(Protocol::HttpBinary)
                .build()
                .map_err(failed("logs"))?;
            providers.logger = Some(
                SdkLoggerProvider::builder()
                    .with_batch_exporter(exporter)
                    .with_resource(resource)
                    .build(),
            );
        }
        Ok(providers)
    }
}

/// What every signal says it comes from: `service.name` and
/// `service.version`, the SDK's own attributes, and those of
/// `OTEL_RESOURCE_ATTRIBUTES`, such as `deployment.environment.name`.
/// `OTEL_SERVICE_NAME` names the service over all of them, as the
/// specification says.
fn resource(service_name: Option<&str>, service: Service) -> Resource {
    let detectors: [Box<dyn ResourceDetector>; 2] = [
        Box::new(TelemetryResourceDetector),
        Box::new(EnvResourceDetector::new()),
    ];
    let resource = Resource::builder_empty()
        .with_attributes([
            KeyValue::new("service.name", service.name),
            KeyValue::new("service.version", service.version),
        ])
        .with_detectors(&detectors);
    match service_name {
        Some(name) => resource.with_service_name(name.to_owned()),
        None => resource,
    }
    .build()
}

fn propagator(propagators: Propagators) -> TextMapCompositePropagator {
    let mut chosen: Vec<Box<dyn TextMapPropagator + Send + Sync>> = Vec::new();
    if propagators.trace_context {
        chosen.push(Box::new(TraceContextPropagator::new()));
    }
    if propagators.baggage {
        chosen.push(Box::new(BaggagePropagator::new()));
    }
    TextMapCompositePropagator::new(chosen)
}

fn start_sentry(
    config: &SentryConfig,
    service: Service,
) -> Result<sentry::ClientInitGuard, TelemetryError> {
    let mut options = sentry::ClientOptions::new();
    options.dsn = Some(config.dsn.parse().map_err(|_| TelemetryError::SentryDsn)?);
    options.release = Some(
        config
            .release
            .clone()
            .unwrap_or_else(|| format!("{}@{}", service.name, service.version))
            .into(),
    );
    options.environment = config.environment.clone().map(Into::into);
    // Reports leave out who made a request and from where. Code that wants
    // more in them adds it, and so decides what Sentry may hold.
    options.send_default_pii = false;
    Ok(sentry::init(options))
}

/// The subscriber every layer is added to: the registry, behind the
/// `RUST_LOG` filter.
type Filtered = Layered<EnvFilter, Registry>;
type BoxedLayer = Box<dyn Layer<Filtered> + Send + Sync>;

/// The log on stdout.
fn stdout(format: LogFormat) -> BoxedLayer {
    match format {
        LogFormat::Pretty => fmt::layer().boxed(),
        LogFormat::Json => fmt::layer().json().boxed(),
    }
}

/// The layers that send telemetry out of the process: OpenTelemetry's for
/// the providers there are, and Sentry's when `sentry` is on.
fn export_layers(providers: &Providers, sentry: bool, service: Service) -> Vec<BoxedLayer> {
    let mut layers = Vec::new();
    if let Some(tracer) = &providers.tracer {
        layers.push(
            tracing_opentelemetry::layer()
                .with_tracer(tracer.tracer(service.name))
                .with_filter(filter_fn(exportable))
                .boxed(),
        );
    }
    if let Some(logger) = &providers.logger {
        layers.push(
            OpenTelemetryTracingBridge::new(logger)
                .with_filter(filter_fn(exportable))
                .boxed(),
        );
    }
    if sentry {
        layers.push(
            sentry_tracing::BreadcrumbLayer::new()
                .with_filter(filter_fn(|metadata| {
                    exportable(metadata) && matches!(*metadata.level(), Level::INFO | Level::WARN)
                }))
                .boxed(),
        );
        layers.push(
            sentry_tracing::ErrorLayer::new()
                .with_filter(filter_fn(|metadata| {
                    exportable(metadata) && *metadata.level() == Level::ERROR
                }))
                .boxed(),
        );
    }
    layers
}

/// The crates that the exporters use to send. What they log is not sent
/// anywhere but stdout: sending it would make them log again, and so on.
const EXPORTERS_CRATES: &[&str] = &["h2", "hyper", "hyper_util", "reqwest", "rustls"];

/// Whether what `metadata` describes may leave the process: everything but
/// what the exporters and their crates log.
fn exportable(metadata: &Metadata<'_>) -> bool {
    let target = metadata.target();
    let of_crate = |name: &str| {
        target
            .strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
    };
    !(target.starts_with("opentelemetry") || EXPORTERS_CRATES.iter().copied().any(of_crate))
}

/// Request headers, as the propagators read them: `F` reads one, and
/// borrows it for `'h`.
struct Headers<'h, F>(F, PhantomData<&'h str>);

/// The headers that a propagator writes, in the order it writes them,
/// without those it leaves empty, such as a `tracestate` with no entries.
#[derive(Default)]
struct Injected(Vec<(String, String)>);

impl Injector for Injected {
    fn set(&mut self, key: &str, value: String) {
        if !value.is_empty() {
            self.0.push((key.to_owned(), value));
        }
    }
}

impl<'h, F> Extractor for Headers<'h, F>
where
    F: Fn(&str) -> Option<&'h str>,
{
    fn get(&self, key: &str) -> Option<&str> {
        (self.0)(key)
    }

    /// Only needed by propagators that are not built in.
    fn keys(&self) -> Vec<&str> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use opentelemetry::{
        logs::{AnyValue, Severity},
        trace::{SpanKind, Status},
    };
    use opentelemetry_sdk::{
        logs::InMemoryLogExporter, propagation::TraceContextPropagator, trace::InMemorySpanExporter,
    };
    use sentry::protocol::{Breadcrumb, Event};

    use super::*;

    const SERVICE: Service = Service {
        name: "bento",
        version: "1.2.3",
    };
    /// A caller's trace, as W3C Trace Context writes it.
    const TRACEPARENT: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

    /// Providers that keep what they export, and the exporters to read.
    fn in_memory() -> (Providers, InMemorySpanExporter, InMemoryLogExporter) {
        let spans = InMemorySpanExporter::default();
        let logs = InMemoryLogExporter::default();
        let providers = Providers {
            tracer: Some(
                SdkTracerProvider::builder()
                    .with_simple_exporter(spans.clone())
                    .build(),
            ),
            meter: None,
            logger: Some(
                SdkLoggerProvider::builder()
                    .with_simple_exporter(logs.clone())
                    .build(),
            ),
        };
        (providers, spans, logs)
    }

    /// Runs `f` with `providers` and, with `sentry`, Sentry's layers,
    /// behind an `info` filter.
    fn with_layers(providers: &Providers, sentry: bool, f: impl FnOnce()) {
        let subscriber = tracing_subscriber::registry()
            .with(EnvFilter::new("info"))
            .with(export_layers(providers, sentry, SERVICE));
        tracing::subscriber::with_default(subscriber, f);
    }

    fn attribute(span: &opentelemetry_sdk::trace::SpanData, key: &str) -> Option<String> {
        span.attributes
            .iter()
            .find(|attribute| attribute.key.as_str() == key)
            .map(|attribute| attribute.value.to_string())
    }

    #[test]
    fn spans_become_traces_named_and_marked_as_their_fields_say() {
        let (providers, spans, _) = in_memory();

        with_layers(&providers, false, || {
            let span = tracing::info_span!(
                "request",
                otel.name = "GET /orders/{id}",
                otel.kind = "server",
                otel.status_code = tracing::field::Empty,
                http.route = "/orders/{id}",
            );
            span.in_scope(|| tracing::info!(order = 42, "found"));
            span.record("otel.status_code", "ERROR");
        });

        let spans = spans.get_finished_spans().unwrap();
        let [span] = spans.as_slice() else {
            panic!("expected one span, got {spans:?}");
        };
        assert_eq!(span.name, "GET /orders/{id}");
        assert_eq!(span.span_kind, SpanKind::Server);
        assert!(
            matches!(span.status, Status::Error { .. }),
            "{:?}",
            span.status
        );
        assert_eq!(
            attribute(span, "http.route").as_deref(),
            Some("/orders/{id}")
        );
        let [event] = span.events.events.as_slice() else {
            panic!("expected one event, got {:?}", span.events);
        };
        assert_eq!(event.name, "found");
    }

    #[test]
    fn a_request_continues_its_callers_trace() {
        let (providers, spans, _) = in_memory();
        global::set_text_map_propagator(TraceContextPropagator::new());

        let mut id = None;
        with_layers(&providers, false, || {
            let span = tracing::info_span!("request");
            continue_trace(&span, |name| (name == "traceparent").then_some(TRACEPARENT));
            id = trace_id(&span);
        });

        assert_eq!(id.as_deref(), Some("0af7651916cd43dd8448eb211c80319c"));
        let spans = spans.get_finished_spans().unwrap();
        let [span] = spans.as_slice() else {
            panic!("expected one span, got {spans:?}");
        };
        assert_eq!(
            span.span_context.trace_id().to_string(),
            "0af7651916cd43dd8448eb211c80319c"
        );
        assert_eq!(span.parent_span_id.to_string(), "b7ad6b7169203331");
    }

    #[test]
    fn a_trace_written_down_can_be_linked_to_later() {
        let (providers, spans, _) = in_memory();
        global::set_text_map_propagator(TraceContextPropagator::new());

        let mut written = Vec::new();
        with_layers(&providers, false, || {
            let request = tracing::info_span!("request");
            continue_trace(&request, |name| {
                (name == "traceparent").then_some(TRACEPARENT)
            });
            written = trace_headers(&request);
        });
        with_layers(&providers, false, || {
            let job = tracing::info_span!("job");
            link_trace(&job, |name| {
                written
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.as_str())
            });
        });

        let spans = spans.get_finished_spans().unwrap();
        let named = |name: &str| spans.iter().find(|span| span.name == name).unwrap();
        let (request, job) = (named("request"), named("job"));
        assert_eq!(written.len(), 1, "{written:?}");
        assert_eq!(written[0].0, "traceparent");
        assert!(
            written[0]
                .1
                .starts_with("00-0af7651916cd43dd8448eb211c80319c-"),
            "{written:?}"
        );
        assert_ne!(
            job.span_context.trace_id(),
            request.span_context.trace_id(),
            "a trace of its own"
        );
        let [link] = job.links.links.as_slice() else {
            panic!("expected one link, got {:?}", job.links);
        };
        assert_eq!(
            link.span_context.trace_id(),
            request.span_context.trace_id()
        );
        assert_eq!(link.span_context.span_id(), request.span_context.span_id());
    }

    #[test]
    fn without_traces_there_is_nothing_to_write_down_or_link_to() {
        with_layers(&Providers::default(), false, || {
            let span = tracing::info_span!("request");
            continue_trace(&span, |name| (name == "traceparent").then_some(TRACEPARENT));
            assert!(trace_headers(&span).is_empty());
            link_trace(&span, |_| None);
        });
    }

    #[test]
    fn without_traces_there_is_no_trace_to_name() {
        with_layers(&Providers::default(), false, || {
            let span = tracing::info_span!("request");
            continue_trace(&span, |name| (name == "traceparent").then_some(TRACEPARENT));
            assert_eq!(trace_id(&span), None);
        });
    }

    #[test]
    fn events_become_logs_in_their_trace() {
        let (providers, _, logs) = in_memory();

        let mut trace = None;
        with_layers(&providers, false, || {
            let span = tracing::info_span!("request");
            span.in_scope(|| tracing::warn!(attempt = 3, "slow answer"));
            trace = trace_id(&span);
            tracing::debug!("below the filter");
        });

        let logs = logs.get_emitted_logs().unwrap();
        let [log] = logs.as_slice() else {
            panic!("expected one log, got {logs:?}");
        };
        let record = &log.record;
        assert_eq!(record.body(), Some(&AnyValue::from("slow answer")));
        assert_eq!(record.severity_number(), Some(Severity::Warn));
        assert!(
            record
                .attributes_iter()
                .any(|(key, value)| key.as_str() == "attempt" && *value == AnyValue::Int(3)),
            "{record:?}"
        );
        assert_eq!(
            record
                .trace_context()
                .map(|context| context.trace_id.to_string()),
            trace
        );
    }

    #[test]
    fn what_the_exporters_crates_log_stays_on_stdout() {
        let (providers, spans, logs) = in_memory();

        let events = sentry::test::with_captured_events(|| {
            with_layers(&providers, true, || {
                let span = tracing::info_span!(target: "hyper::client", "connect");
                span.in_scope(|| {
                    tracing::error!(target: "opentelemetry_sdk", "export failed");
                    tracing::error!(target: "reqwest::connect", "connection refused");
                    tracing::warn!(target: "hyper_util::client", "retrying");
                });
            });
        });

        assert_eq!(spans.get_finished_spans().unwrap(), []);
        assert_eq!(logs.get_emitted_logs().unwrap().len(), 0);
        assert_eq!(events.len(), 0, "{events:?}");

        with_layers(&providers, false, || {
            tracing::warn!(target: "hyperdrive", "a crate of its own");
        });
        assert_eq!(logs.get_emitted_logs().unwrap().len(), 1);
    }

    fn breadcrumbs(event: &Event<'_>) -> Vec<String> {
        event
            .breadcrumbs
            .iter()
            .filter_map(|breadcrumb: &Breadcrumb| breadcrumb.message.clone())
            .collect()
    }

    #[test]
    fn errors_become_sentry_issues_after_their_breadcrumbs() {
        let events = sentry::test::with_captured_events(|| {
            with_layers(&Providers::default(), true, || {
                tracing::debug!("below the filter");
                tracing::info!("signed in");
                tracing::warn!("slow answer");
                tracing::error!(order = 42, "could not save the order");
            });
        });

        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert_eq!(event.message.as_deref(), Some("could not save the order"));
        assert_eq!(event.level, sentry::Level::Error);
        assert_eq!(breadcrumbs(event), ["signed in", "slow answer"]);
    }

    /// So that issues are told apart by what failed, not all filed under
    /// the same message: `web` logs an internal error's cause this way.
    #[test]
    fn an_error_value_becomes_the_issues_exception() {
        let cause = std::io::Error::other("disk full");

        let events = sentry::test::with_captured_events(|| {
            with_layers(&Providers::default(), true, || {
                tracing::error!(error = &cause as &dyn std::error::Error, "internal error");
            });
        });

        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        let exception = event.exception.last().expect("an exception");
        assert_eq!(exception.value.as_deref(), Some("disk full"));
    }

    #[test]
    fn a_requests_errors_carry_its_name_tags_and_trace() {
        let (providers, _, _) = in_memory();
        global::set_text_map_propagator(TraceContextPropagator::new());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();

        let events = sentry::test::with_captured_events(|| {
            with_layers(&providers, true, || {
                tracing::info!("before the request");
                let span = tracing::info_span!("request");
                continue_trace(&span, |name| (name == "traceparent").then_some(TRACEPARENT));
                runtime.block_on(report_errors(
                    "GET /orders/{id}",
                    &[("request_id", "r-1")],
                    &span,
                    async {
                        tracing::info!("looking it up");
                        tracing::error!("internal error");
                    },
                ));
                tracing::error!("after the request");
            });
        });

        let [during, after] = events.as_slice() else {
            panic!("expected two events, got {events:?}");
        };
        assert_eq!(during.transaction.as_deref(), Some("GET /orders/{id}"));
        assert_eq!(
            during.tags.get("request_id").map(String::as_str),
            Some("r-1")
        );
        let Some(sentry::protocol::Context::Trace(trace)) = during.contexts.get("trace") else {
            panic!("no trace in {:?}", during.contexts);
        };
        assert_eq!(
            trace.trace_id.to_string(),
            "0af7651916cd43dd8448eb211c80319c"
        );
        assert_eq!(
            breadcrumbs(during),
            ["before the request", "looking it up"],
            "its own breadcrumbs, after those from before it began"
        );
        assert_eq!(after.transaction, None);
        assert!(!after.tags.contains_key("request_id"));
        assert_eq!(breadcrumbs(after), ["before the request"]);
    }

    #[test]
    fn the_resource_names_the_service_unless_the_environment_does() {
        let resource = resource(None, SERVICE);
        assert_eq!(
            resource
                .get(&"service.name".into())
                .map(|value| value.to_string()),
            Some("bento".to_owned())
        );
        assert_eq!(
            resource
                .get(&"service.version".into())
                .map(|value| value.to_string()),
            Some("1.2.3".to_owned())
        );

        let resource = self::resource(Some("orders-eu"), SERVICE);
        assert_eq!(
            resource
                .get(&"service.name".into())
                .map(|value| value.to_string()),
            Some("orders-eu".to_owned())
        );
    }

    #[test]
    fn the_propagators_read_only_what_they_are_told_to() {
        let parent = |propagators| {
            let headers = Headers(
                |name: &str| (name == "traceparent").then_some(TRACEPARENT),
                PhantomData,
            );
            propagator(propagators)
                .extract(&headers)
                .span()
                .span_context()
                .is_valid()
        };

        assert!(parent(Propagators {
            trace_context: true,
            baggage: true
        }));
        assert!(!parent(Propagators {
            trace_context: false,
            baggage: true
        }));
    }
}
