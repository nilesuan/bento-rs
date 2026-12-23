//! What a job keeps of its request's trace while no propagator is set, as with
//! `OTEL_PROPAGATORS=none`. In a file of its own: the propagators are the whole
//! process's, and the tests beside the code set them.

use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
use platform::telemetry::{link_trace, trace_headers};
use tracing_subscriber::layer::SubscriberExt as _;

#[test]
fn a_trace_is_written_down_and_linked_to_without_a_propagator() {
    let spans = InMemorySpanExporter::default();
    // Kept to the end: the exporter forgets its spans as the provider goes.
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(spans.clone())
        .build();
    let layer = tracing_opentelemetry::layer().with_tracer(provider.tracer("test"));
    let subscriber = tracing_subscriber::registry().with(layer);

    let written = tracing::subscriber::with_default(subscriber, || {
        let written = trace_headers(&tracing::info_span!("request"));
        link_trace(&tracing::info_span!("job"), |name| {
            let header = written.iter().find(|(key, _)| key == name)?;
            Some(header.1.as_str())
        });
        written
    });

    let names: Vec<_> = written.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["traceparent"], "this trace has no `tracestate`");
    let spans = spans.get_finished_spans().unwrap();
    let [request, job] = spans.as_slice() else {
        panic!("expected two spans, got {spans:?}");
    };
    let linked: Vec<_> = job.links.iter().map(|link| &link.span_context).collect();
    assert_eq!(linked.len(), 1, "{linked:?}");
    assert_eq!(linked[0].trace_id(), request.span_context.trace_id());
    assert_eq!(linked[0].span_id(), request.span_context.span_id());
    assert_ne!(job.span_context.trace_id(), linked[0].trace_id());
}
