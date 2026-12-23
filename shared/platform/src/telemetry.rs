//! Logs, traces, metrics and error reports.
//!
//! Code records what happens through `tracing`, events and spans, and
//! records metrics through the OpenTelemetry API
//! (`opentelemetry::global::meter`). It never names a backend: [`init`]
//! sends what it records where [`TelemetryConfig`] says.
//!
//! - **stdout** gets the log, as `LOG_FORMAT` says, or **stderr** does, in a
//!   process that prints an answer on stdout ([`LogOutput`]).
//! - **OpenTelemetry**, once an endpoint is set, exports spans as traces,
//!   events as logs, and the metrics, over OTLP/HTTP: to a collector or an
//!   agent, or straight to a backend that takes OTLP.
//! - **Sentry**, once `SENTRY_DSN` is set, turns events at `ERROR`, and
//!   panics, into issues, with the `INFO` and `WARN` events before them as
//!   their breadcrumbs.
//!
//! `RUST_LOG` filters what each of them gets, but the AWS SDK's crates
//! record nothing past `DEBUG`, whatever it says: at `TRACE`, they would log
//! each request whole (ADR 0050). Nor does OpenTelemetry's SDK record a
//! caller's `baggage` header that it cannot read, which it would log whole,
//! up to 64 times. Every request is traced by the server's middleware, which
//! also calls [`continue_trace`], [`trace_id`] and [`report_errors`].

use std::{future::Future, marker::PhantomData, sync::Arc, time::Duration};

use opentelemetry::{
    KeyValue, global,
    propagation::{Extractor, Injector, TextMapCompositePropagator, TextMapPropagator},
    trace::{TraceContextExt, TracerProvider as _},
};
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::{
    LogExporter, MetricExporter, Protocol, SpanExporter, WithExportConfig, WithHttpConfig,
};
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
    filter::{FilterFn, LevelFilter, ParseError, filter_fn},
    fmt::{self, writer::BoxMakeWriter},
    layer::{Layered, SubscriberExt},
    util::{SubscriberInitExt, TryInitError},
};
use uuid::Uuid;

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
    #[error("could not build the HTTP client for {signal}: {reason}")]
    HttpClient {
        signal: &'static str,
        reason: String,
    },
}

/// The last segment of a target whose events stay on stdout: they are
/// never exported, to OpenTelemetry or to Sentry. An event that holds a
/// secret, such as an email logged with its link, uses
/// `target: concat!(module_path!(), "::local_only")`, which `RUST_LOG`
/// directives for its crate or module still match.
pub const LOCAL_ONLY: &str = "local_only";

/// The program that telemetry comes from.
#[derive(Debug, Clone, Copy)]
pub struct Service {
    /// The binary's name, such as `bento`: OpenTelemetry's `service.name`
    /// unless `OTEL_SERVICE_NAME` says otherwise, and with the version,
    /// Sentry's release (`bento@0.1.0`) unless `SENTRY_RELEASE` does.
    pub name: &'static str,
    /// The crate's version: `service.version`.
    pub version: &'static str,
    /// The commit the binary was built from, when the build said
    /// (`GIT_COMMIT`): OpenTelemetry's `vcs.ref.head.revision`, and the
    /// build in Sentry's release (`bento@0.1.0+<commit>`). Two builds of
    /// one version are told apart by it. `None` in a build without it,
    /// such as `cargo run`'s.
    pub commit: Option<&'static str>,
}

impl Service {
    /// Sentry's release, unless `SENTRY_RELEASE` names another:
    /// `<name>@<version>`, and `+<commit>` when the build names its commit,
    /// as Sentry writes a build of a version.
    fn release(&self) -> String {
        match self.commit {
            Some(commit) => format!("{}@{}+{commit}", self.name, self.version),
            None => format!("{}@{}", self.name, self.version),
        }
    }
}

/// The OpenTelemetry semantic convention for the revision that a program
/// was built from: in Git, the commit's full hash.
const VCS_REVISION: &str = "vcs.ref.head.revision";

/// The OpenTelemetry semantic convention for which of a service's running
/// processes sent a signal.
const INSTANCE_ID: &str = "service.instance.id";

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

/// Which of its two streams a process writes its log to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogOutput {
    /// For a process whose output is its log.
    Stdout,
    /// For one that prints an answer, which then has stdout to itself:
    /// whoever reads it needs no filter that also drops the log elsewhere.
    Stderr,
}

/// Installs the global tracing subscriber, which logs to `output`, and, when
/// they are configured, the OpenTelemetry exporters and Sentry. Call it
/// once, at startup, before the async runtime starts, and keep what it
/// returns until the process ends.
pub fn init(
    log: &LogConfig,
    output: LogOutput,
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

    let mut layers = vec![written(log.format, output)];
    layers.extend(export_layers(&providers, sentry.is_some(), service));
    filtered(filter).with(layers).try_init()?;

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

/// What it takes to link to `span` later: the headers of W3C Trace Context,
/// `traceparent` and `tracestate`, whatever `OTEL_PROPAGATORS` says. Empty
/// while traces are not exported. A queued job keeps them, so that each of
/// its tries can link to the trace that queued it.
///
/// Never `baggage`, in which a caller may send anything: a link has no use
/// for it (ADR 0124).
pub fn trace_headers(span: &Span) -> Vec<(String, String)> {
    let mut headers = Injected::default();
    TraceContextPropagator::new().inject_context(&span.context(), &mut headers);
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
    let context = TraceContextPropagator::new().extract(&headers);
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

/// `future`, reporting errors where the code that calls this does: for a
/// task that it spawns, which would otherwise report to the thread's hub,
/// without the breadcrumbs and tags of [`report_errors`].
pub fn in_current_reports<F: Future>(future: F) -> impl Future<Output = F::Output> {
    future.bind_hub(Hub::current())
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
        let resource = resource(
            otel.service_name.as_deref(),
            service,
            Box::new(EnvResourceDetector::new()),
        );
        let failed = |signal| move |source| TelemetryError::Exporter { signal, source };
        let mut providers = Self::default();
        if otel.traces {
            let exporter = SpanExporter::builder()
                .with_http()
                .with_http_client(otlp_client("traces")?)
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
                .with_http_client(otlp_client("metrics")?)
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
                .with_http_client(otlp_client("logs")?)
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

/// The HTTP client of one signal's exporter: the SDK's own, with its
/// timeout, but following no redirect. A redirect would carry the ingest
/// key's headers, such as `x-honeycomb-team` or `dd-api-key`, to another
/// origin: reqwest keeps every header but `Authorization` across one.
fn otlp_client(signal: &'static str) -> Result<reqwest::blocking::Client, TelemetryError> {
    let timeout = otlp_timeout(signal);
    let failed = |reason: String| TelemetryError::HttpClient { signal, reason };
    // A blocking client may not be built on an async runtime's thread,
    // which this may be called from: the SDK builds its own on a thread.
    std::thread::spawn(move || {
        reqwest::blocking::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
    })
    .join()
    .map_err(|_| failed("the thread building it panicked".to_owned()))?
    .map_err(|err| failed(err.to_string()))
}

/// How long one export may take, as the SDK reads it when it builds the
/// client itself: `OTEL_EXPORTER_OTLP_<SIGNAL>_TIMEOUT`, else
/// `OTEL_EXPORTER_OTLP_TIMEOUT`, in milliseconds; 10 seconds otherwise.
/// Configuration has checked both.
fn otlp_timeout(signal: &str) -> Duration {
    let own = format!("OTEL_EXPORTER_OTLP_{}_TIMEOUT", signal.to_ascii_uppercase());
    [own.as_str(), "OTEL_EXPORTER_OTLP_TIMEOUT"]
        .into_iter()
        .find_map(|name| std::env::var(name).ok()?.parse().ok())
        .map_or(Duration::from_secs(10), Duration::from_millis)
}

/// Sentry's reqwest transport, on a client that follows no redirect: one
/// would carry `X-Sentry-Auth`, the DSN's key, to another origin.
struct NoRedirects;

impl sentry::TransportFactory for NoRedirects {
    fn create_transport_with_options(
        &self,
        options: sentry::TransportOptions,
    ) -> Arc<dyn sentry::Transport> {
        let transport = sentry::transports::ReqwestHttpTransportOptions::from(options);
        match reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
        {
            Ok(client) => Arc::new(transport.with_client(client).build()),
            // Only without a TLS backend, which the build always has.
            Err(_) => Arc::new(transport.build()),
        }
    }
}

/// What every signal says it comes from: `service.name`,
/// `service.version`, the process ([`INSTANCE_ID`]) and, when the build
/// named it, the commit ([`VCS_REVISION`]); the SDK's own attributes; and
/// those of `environment`, which reads `OTEL_RESOURCE_ATTRIBUTES`, such as
/// `deployment.environment.name`, and which win over the code's.
/// `OTEL_SERVICE_NAME` names the service over all of them, as the
/// specification says.
///
/// The process is named by a new UUID, unless the environment names it. A
/// blank name there is none, as a blank setting is: it is what
/// `service.instance.id=$POD_NAME` says where `POD_NAME` is not set, and
/// instances that share it would be one again. So a process calls this once,
/// and gives every signal what it returns.
fn resource(
    service_name: Option<&str>,
    service: Service,
    environment: Box<dyn ResourceDetector>,
) -> Resource {
    let process_is_named = environment
        .detect()
        .get(&INSTANCE_ID.into())
        .is_some_and(|id| !id.as_str().trim().is_empty());
    let detectors: [Box<dyn ResourceDetector>; 2] =
        [Box::new(TelemetryResourceDetector), environment];
    let mut attributes = vec![
        KeyValue::new("service.name", service.name),
        KeyValue::new("service.version", service.version),
    ];
    if let Some(commit) = service.commit {
        attributes.push(KeyValue::new(VCS_REVISION, commit));
    }
    let mut resource = Resource::builder_empty()
        .with_attributes(attributes)
        .with_detectors(&detectors);
    if !process_is_named {
        resource = resource.with_attribute(KeyValue::new(INSTANCE_ID, Uuid::new_v4().to_string()));
    }
    if let Some(name) = service_name {
        resource = resource.with_service_name(name.to_owned());
    }
    resource.build()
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
            .unwrap_or_else(|| service.release())
            .into(),
    );
    options.environment = config.environment.clone().map(Into::into);
    // Reports leave out who made a request and from where. Code that wants
    // more in them adds it, and so decides what Sentry may hold.
    options.send_default_pii = false;
    options.transport = Some(Arc::new(NoRedirects));
    Ok(sentry::init(options))
}

/// The subscriber every layer is added to: the registry, behind the
/// `RUST_LOG` filter, then [`recordable`].
type Filtered = Layered<FilterFn<fn(&Metadata<'_>) -> bool>, Layered<EnvFilter, Registry>>;
type BoxedLayer = Box<dyn Layer<Filtered> + Send + Sync>;

/// The registry behind `filter`, which `RUST_LOG` gives, then
/// [`recordable`], which holds back what no `RUST_LOG` may let through. A
/// span or event reaches the layers only when both let it through.
fn filtered(filter: EnvFilter) -> Filtered {
    tracing_subscriber::registry()
        .with(filter)
        .with(filter_fn(recordable as fn(&Metadata<'_>) -> bool))
}

/// How the AWS SDK's crates' names start, and so the targets of what they
/// record: `aws_config`, `aws_sigv4`, `aws_smithy_runtime`, `aws_sdk_sesv2`
/// and the others.
const AWS_SDK: &str = "aws_";

/// The most that the AWS SDK's crates record, whatever `RUST_LOG` says. At
/// `TRACE`, they log each request they send whole, and each response they
/// read unless its operation marks it sensitive: through SES an email, its
/// link included, and through SQS a job's payload (ADR 0050).
const AWS_SDK_LEVEL: LevelFilter = LevelFilter::DEBUG;

/// How the names start of what OpenTelemetry's SDK logs, at `WARN`, for each
/// part of a `baggage` header that it cannot read. Each holds the header
/// whole, up to 8 KB of whatever a caller wrote, and a header may have 64
/// such parts.
const UNREAD_BAGGAGE: &str = "BaggagePropagator.Extract.Invalid";

/// Whether what `metadata` describes may be recorded at all, whatever
/// `RUST_LOG` lets through: everything but [`UNREAD_BAGGAGE`], and the AWS
/// SDK's spans and events past [`AWS_SDK_LEVEL`]. No directive lets those
/// through, not one for a module of the SDK's, nor one for the spans it runs
/// in.
fn recordable(metadata: &Metadata<'_>) -> bool {
    let of_aws = metadata.target().starts_with(AWS_SDK) && *metadata.level() > AWS_SDK_LEVEL;
    !of_aws && !metadata.name().starts_with(UNREAD_BAGGAGE)
}

/// The log on `output`.
fn written(format: LogFormat, output: LogOutput) -> BoxedLayer {
    let layer = fmt::layer().with_writer(match output {
        LogOutput::Stdout => BoxMakeWriter::new(std::io::stdout),
        LogOutput::Stderr => BoxMakeWriter::new(std::io::stderr),
    });
    match format {
        LogFormat::Pretty => layer.boxed(),
        LogFormat::Json => layer.json().boxed(),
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
/// what the exporters and their crates log, and [`LOCAL_ONLY`] events.
fn exportable(metadata: &Metadata<'_>) -> bool {
    let target = metadata.target();
    if target.rsplit("::").next() == Some(LOCAL_ONLY) {
        return false;
    }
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
    use std::{collections::BTreeSet, error::Error as _, io, sync::Mutex};

    use opentelemetry::{
        baggage::BaggageExt as _,
        logs::{AnyValue, Severity},
        trace::{SpanKind, Status},
    };
    use opentelemetry_sdk::{logs::InMemoryLogExporter, trace::InMemorySpanExporter};
    use sentry::protocol::{Breadcrumb, Event};

    use super::*;

    const SERVICE: Service = Service {
        name: "bento",
        version: "1.2.3",
        commit: None,
    };
    /// A build that named its commit.
    const COMMIT: &str = "3f2a9c1d5e7b8a6c4d2e0f1a3b5c7d9e1f2a4b6c";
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
        with_rust_log(providers, sentry, "info", f);
    }

    /// Runs `f` as [`with_layers`] does, behind `directives` as `RUST_LOG`.
    fn with_rust_log(providers: &Providers, sentry: bool, directives: &str, f: impl FnOnce()) {
        let filter = EnvFilter::try_new(directives).unwrap();
        let subscriber = filtered(filter).with(export_layers(providers, sentry, SERVICE));
        let subscriber = tracing::Dispatch::new(subscriber);
        // Keeps the subscriber until the process ends, or the tests could
        // wait for themselves. As another test makes its own, tracing-core
        // locks its list of them all, and may then be the last to let go of
        // this one. The logger provider in it logs that it is dropped, and
        // tracing-core takes the same lock to register that event (issue
        // 3644 of tokio-rs/tracing).
        std::mem::forget(subscriber.clone());
        tracing::dispatcher::with_default(&subscriber, f);
    }

    /// Dropped with its test, a subscriber could hang them all.
    #[test]
    fn a_subscriber_stays_when_its_test_is_over() {
        let (providers, _, _) = in_memory();
        let mut subscriber = None;
        with_layers(&providers, false, || {
            subscriber = Some(tracing::dispatcher::get_default(
                tracing::Dispatch::downgrade,
            ));
        });
        let subscriber = subscriber.expect("the closure ran");
        assert!(subscriber.upgrade().is_some(), "it went with its test");
    }

    /// The bodies of the log records that `logs` got, in order.
    fn bodies(logs: &InMemoryLogExporter) -> Vec<AnyValue> {
        logs.get_emitted_logs()
            .unwrap()
            .into_iter()
            .filter_map(|log| log.record.body().cloned())
            .collect()
    }

    fn attribute(span: &opentelemetry_sdk::trace::SpanData, key: &str) -> Option<String> {
        span.attributes
            .iter()
            .find(|attribute| attribute.key.as_str() == key)
            .map(|attribute| attribute.value.to_string())
    }

    /// What a deployment sets in `OTEL_RESOURCE_ATTRIBUTES`, which a test
    /// cannot set without setting it for every test of the process.
    struct Environment(&'static [(&'static str, &'static str)]);

    impl ResourceDetector for Environment {
        fn detect(&self) -> Resource {
            Resource::builder_empty()
                .with_attributes(
                    self.0
                        .iter()
                        .map(|(key, value)| KeyValue::new(*key, *value)),
                )
                .build()
        }
    }

    /// What `service` says it comes from, where the environment says nothing.
    fn resource_of(service_name: Option<&str>, service: Service) -> Resource {
        resource(service_name, service, Box::new(Environment(&[])))
    }

    /// Without the id, the series of two instances are one to a backend.
    #[test]
    fn a_process_names_itself_with_a_new_uuid_unless_the_environment_names_it() {
        let instance = |environment| {
            resource(None, SERVICE, Box::new(Environment(environment)))
                .get(&INSTANCE_ID.into())
                .expect("every process has an id")
                .to_string()
        };

        let first = instance(&[]);
        assert!(Uuid::parse_str(&first).is_ok(), "{first} is not a UUID");
        assert_ne!(first, instance(&[]), "two processes, two ids");
        assert_eq!(instance(&[(INSTANCE_ID, "web-1")]), "web-1");
        for blank in [&[(INSTANCE_ID, "")], &[(INSTANCE_ID, " ")]] {
            let id = instance(blank);
            assert!(Uuid::parse_str(&id).is_ok(), "{blank:?} gave {id:?}");
        }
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

    /// Sets the propagators that `OTEL_PROPAGATORS` names by default. They
    /// are the whole process's, so every test that needs some sets these.
    fn propagate_by_default() {
        global::set_text_map_propagator(propagator(Propagators {
            trace_context: true,
            baggage: true,
        }));
    }

    #[test]
    fn a_request_continues_its_callers_trace() {
        let (providers, spans, _) = in_memory();
        propagate_by_default();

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
        propagate_by_default();

        let mut written = Vec::new();
        with_layers(&providers, false, || {
            let request = tracing::info_span!("request");
            continue_trace(&request, |name| match name {
                "traceparent" => Some(TRACEPARENT),
                "baggage" => Some("k=v"),
                _ => None,
            });
            let context = request.context();
            assert!(context.baggage().get("k").is_some(), "the request has it");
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

    #[test]
    fn local_only_events_stay_on_stdout() {
        let (providers, _, logs) = in_memory();

        let events = sentry::test::with_captured_events(|| {
            with_layers(&providers, true, || {
                tracing::info!(target: "mail::senders::local_only", body = "a link", "email");
                tracing::error!("an error after it");
            });
        });

        assert_eq!(logs.get_emitted_logs().unwrap().len(), 1, "only the error");
        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert!(breadcrumbs(event).is_empty(), "{:?}", breadcrumbs(event));
    }

    #[test]
    fn the_aws_sdk_records_nothing_past_debug_whatever_rust_log_says() {
        // Where aws-smithy-runtime logs each request it sends, whole.
        const ORCHESTRATOR: &str = "aws_smithy_runtime::client::orchestrator";

        for directives in [
            "trace",
            "info,aws_smithy_runtime=trace",
            "info,aws_smithy_runtime::client::orchestrator=trace",
            "info,[invoke]=trace",
        ] {
            let (providers, spans, logs) = in_memory();

            with_rust_log(&providers, false, directives, || {
                tracing::debug_span!(target: ORCHESTRATOR, "invoke").in_scope(|| {
                    tracing::trace_span!(target: ORCHESTRATOR, "attempt").in_scope(|| {
                        tracing::trace!(
                            target: ORCHESTRATOR,
                            request = "an email, its link included",
                            "transmitting request"
                        );
                    });
                    tracing::debug!(target: ORCHESTRATOR, "retry strategy has OKed initial request");
                });
            });

            let spans = spans.get_finished_spans().unwrap();
            let names: Vec<_> = spans.iter().map(|span| span.name.as_ref()).collect();
            assert_eq!(names, ["invoke"], "RUST_LOG={directives}");
            assert_eq!(
                bodies(&logs),
                [AnyValue::from("retry strategy has OKed initial request")],
                "RUST_LOG={directives}"
            );
        }
    }

    /// The lines that would go to stdout.
    #[derive(Clone, Default)]
    struct Stdout(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Stdout {
        fn write(&mut self, line: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(line);
            Ok(line.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_baggage_that_cannot_be_read_does_not_reach_the_log() {
        const EMAIL: &str = "ada@example.com";
        propagate_by_default();
        let stdout = Stdout::default();
        let lines = stdout.clone();
        let subscriber =
            filtered(EnvFilter::new("trace")).with(fmt::layer().with_writer(move || lines.clone()));

        // No value, one that is no UTF-8, and more than a header may hold.
        let headers = [EMAIL.into(), format!("{EMAIL}=%FF"), EMAIL.repeat(600)];
        tracing::subscriber::with_default(subscriber, || {
            for baggage in &headers {
                let request = tracing::info_span!("request");
                continue_trace(&request, |name| (name == "baggage").then_some(baggage));
            }
        });

        let log = String::from_utf8(stdout.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("exceeds W3C maximum length"), "{log}");
        assert!(!log.contains(EMAIL), "{log}");
    }

    #[test]
    fn rust_log_still_decides_for_every_other_crate() {
        let (providers, _, logs) = in_memory();

        with_rust_log(&providers, false, "trace", || {
            tracing::trace!(target: "notifications_infrastructure::ses", "sending");
        });

        assert_eq!(bodies(&logs), [AnyValue::from("sending")]);
    }

    #[test]
    fn exporters_follow_no_redirect() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = 0;
            listener.set_nonblocking(false).unwrap();
            for stream in listener.incoming().take(1) {
                use std::io::{Read, Write};
                let mut stream = stream.unwrap();
                let mut request = [0; 1024];
                let _ = stream.read(&mut request).unwrap();
                requests += 1;
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{address}/elsewhere\r\n\
                             Content-Length: 0\r\nConnection: close\r\n\r\n"
                        )
                        .as_bytes(),
                    )
                    .unwrap();
            }
            requests
        });

        let answer = otlp_client("traces")
            .unwrap()
            .post(format!("http://{address}/v1/traces"))
            .header("x-honeycomb-team", "key")
            .send()
            .unwrap();

        assert_eq!(answer.status(), 307);
        assert_eq!(server.join().unwrap(), 1, "the redirect was not followed");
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

    /// A worker logs an internal error's cause as its error, and the whole
    /// error in `details`. Given the `AppError` itself, Sentry would name
    /// the issue after the last error of its chain, the `AppError`: every
    /// internal error would read "internal error".
    #[test]
    fn an_internal_errors_cause_names_the_issue() {
        let err = kernel::AppError::internal(std::io::Error::other("disk full"));

        let events = sentry::test::with_captured_events(|| {
            with_layers(&Providers::default(), true, || {
                tracing::error!(
                    error = err.source().unwrap_or(&err),
                    details = ?err,
                    "claiming jobs failed"
                );
            });
        });

        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        let exceptions: Vec<_> = event
            .exception
            .iter()
            .map(|exception| exception.value.as_deref())
            .collect();
        assert_eq!(exceptions, [Some("disk full")]);
        let Some(sentry::protocol::Context::Other(fields)) =
            event.contexts.get("Rust Tracing Fields")
        else {
            panic!("no fields: {:?}", event.contexts);
        };
        let details = fields["details"].as_str().expect("details, as text");
        assert!(
            details.contains("internal") && details.contains("disk full"),
            "{details}"
        );
    }

    #[test]
    fn a_task_spawned_with_the_current_reports_reports_with_its_spawner() {
        // One thread, which the log's subscriber is on. The spawned task
        // is polled apart from the future that spawned it, so without
        // `in_current_reports` it reports to the thread's hub.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();

        let events = sentry::test::with_captured_events(|| {
            with_layers(&Providers::default(), true, || {
                runtime.block_on(report_errors(
                    "files:DeleteContent",
                    &[("job.id", "j-1")],
                    &Span::none(),
                    async {
                        tracing::info!("claimed");
                        let task = tokio::spawn(in_current_reports(async {
                            tracing::warn!("the store is slow");
                            tracing::error!("the handler failed");
                        }));
                        task.await.unwrap();
                    },
                ));
            });
        });

        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert_eq!(event.tags.get("job.id").map(String::as_str), Some("j-1"));
        assert_eq!(breadcrumbs(event), ["claimed", "the store is slow"]);
    }

    #[test]
    fn a_requests_errors_carry_its_name_tags_and_trace() {
        let (providers, _, _) = in_memory();
        propagate_by_default();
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
        let resource = resource_of(None, SERVICE);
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

        let resource = resource_of(Some("orders-eu"), SERVICE);
        assert_eq!(
            resource
                .get(&"service.name".into())
                .map(|value| value.to_string()),
            Some("orders-eu".to_owned())
        );
    }

    #[test]
    fn the_resource_names_the_commit_only_when_the_build_did() {
        let read = |resource: &Resource| {
            resource
                .get(&VCS_REVISION.into())
                .map(|value| value.to_string())
        };

        let built = Service {
            commit: Some(COMMIT),
            ..SERVICE
        };
        assert_eq!(read(&resource_of(None, built)).as_deref(), Some(COMMIT));
        assert_eq!(
            resource_of(None, built)
                .get(&"service.version".into())
                .map(|value| value.to_string())
                .as_deref(),
            Some("1.2.3"),
            "the version stays the version"
        );
        assert_eq!(read(&resource_of(None, SERVICE)), None);
    }

    /// The names of what every export says it comes from are a promise (ADR
    /// 0110), which the plan makes; `server/tests/telemetry_names.rs` holds
    /// the server to those of its spans and metrics.
    #[test]
    fn the_resource_has_the_attributes_that_are_promised_and_no_other() {
        let plan = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/product/observability-plan.md"
        ))
        .expect("the plan can be read");
        let (_, section) = plan
            .split_once("\n#### Resource attributes\n")
            .expect("the plan lists them");
        let promised: BTreeSet<&str> = section
            .lines()
            .skip_while(|line| !line.starts_with('|'))
            .map_while(|line| line.strip_prefix('|'))
            .filter_map(|row| row.trim_start().strip_prefix('`')?.split('`').next())
            .collect();

        let resource = resource_of(
            None,
            Service {
                commit: Some(COMMIT),
                ..SERVICE
            },
        );
        let has: BTreeSet<&str> = resource
            .iter()
            .map(|(key, _)| key.as_str())
            // The SDK's own, which are its to name.
            .filter(|key| !key.starts_with("telemetry.sdk."))
            .collect();
        assert_eq!(
            has, promised,
            "the resource, and docs/product/observability-plan.md, \"Resource attributes\". A \
             promised name changes only as ADR 0110 says. A new one gets a row there"
        );
    }

    #[test]
    fn sentrys_release_is_the_version_and_the_build_its_commit() {
        let built = Service {
            commit: Some(COMMIT),
            ..SERVICE
        };

        assert_eq!(built.release(), format!("bento@1.2.3+{COMMIT}"));
        assert_eq!(SERVICE.release(), "bento@1.2.3");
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
