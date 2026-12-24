# 0017. Record with `tracing`, export over OpenTelemetry, and report errors to Sentry

- Status: accepted
- Date: 2026-12-04
- Amended by [0103](0103-send-email-through-jobs.md): `jobs.try.duration`, by `job.kind`, replaces `notifications.deliveries`, and no worker of the notifications module counts deliveries any more
- Amended by [0110](0110-promise-the-names-of-spans-metrics-and-attributes.md): the names of spans, metrics, attributes and resource attributes are promised across releases, and each process exports a `service.instance.id` of its own
- Amended by [0111](0111-give-each-graphql-operation-a-span-and-a-duration.md): each GraphQL operation has a span inside its request's, and a duration, which say why a failed one failed
- Amended by [0112](0112-measure-the-backlogs-of-jobs-and-of-email.md): gauges say how many jobs and emails wait, for how long, and how many dead jobs are kept
- Amended by [0124](0124-keep-a-jobs-trace-without-its-callers-baggage.md): `baggage` stays a default propagator, and a job keeps none of it
- Amended by [0133](0133-log-reused-tokens-and-refused-sign-ins-and-count-denials.md): a refresh token used twice and a refused sign-in are logged, and denials are counted, never saying whose

## Context

The server logged to stdout, pretty or JSON, with a span for each request. It exported nothing: no traces, no metrics, and no error reports. The request was for observability that each project can switch:
- OpenTelemetry by default;
- Sentry, Grafana, Dynatrace, New Relic, Datadog and others, as a project needs them.

The backends overlap more than their products suggest.
- **OTLP everywhere.** Grafana Cloud, Honeycomb, New Relic, Dynatrace and Datadog all take traces, metrics and logs over OTLP, straight or through their agents. So does the OpenTelemetry Collector, which forwards to anything else. Sentry takes traces and logs over OTLP, but not metrics.
- **Error tracking.** What Sentry adds is grouping errors into issues, with breadcrumbs, releases and alerts. OTLP has no equivalent.

The constraints are the repository's:
- modules depend on no framework in their inner layers, and on no other module (rules 2 and 3);
- secrets never reach the logs (rule 14);
- configuration comes from the environment.

Alternatives:

- **Each vendor's SDK.** Each brings its own API, configuration and dependencies, and several have no maintained Rust SDK. Switching would mean changing code.
- **A telemetry port, implemented by a module or by adapters, as the cache is.** Code would call a port for every event, and `tracing` already is that interface: every crate in the tree writes to it. Telemetry is not a business capability, and has no data of its own.
- **Always export to a collector.** The server would stay the simplest, but every project and every developer would need one running. The server exports itself instead, and the guide recommends a collector where a project wants one.
- **OTLP over gRPC.** It would add tonic, prost and their dependencies. Every backend takes OTLP over HTTP, and a collector takes it and forwards over gRPC.
- **Sentry's OpenTelemetry integration** (`sentry-opentelemetry`) turns OpenTelemetry spans into Sentry transactions. It needs OpenTelemetry 0.32, and this workspace uses 0.33. Traces reach Sentry over OTLP instead.

## Decision

- **Code records through `tracing`**, in every layer, as before: events, and spans for work worth timing.
  - Metrics use OpenTelemetry's API, in adapters and in `server` only.
  - The architecture test counts telemetry's crates among `FRAMEWORK_CRATES`, so that inner layers cannot name a backend. They are `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp`, `opentelemetry-appender-tracing`, `tracing-opentelemetry` and `sentry`.
- **`platform::telemetry::init` builds one subscriber.**
  - **Layers:**
    - stdout, as before;
    - OpenTelemetry: spans become traces, events become log records, and the SDK's meter provider holds the metrics;
    - Sentry: `ERROR` events and panics become issues, with `INFO` and `WARN` events as breadcrumbs.
  - **What is never exported:** what the exporters' own crates log (h2, hyper, reqwest, rustls, OpenTelemetry's) stays on stdout, so that a failing export cannot feed itself.
  - **On shutdown:** once the server has stopped, each signal gets up to 5 seconds to send what is pending, and then Sentry its 2.
- **OpenTelemetry exports over OTLP/HTTP with protobuf**, the only protocol built in.
  - It is configured by OpenTelemetry's standard variables, which the SDK reads.
  - A signal is exported once an endpoint is set for it, or once `OTEL_<SIGNAL>_EXPORTER=otlp`, so nothing leaves the process until a project asks.
  - At startup, the server checks the values that the SDK would ignore or misread without a word: protocols, compression, timeouts, temporality, header syntax, the sampler, the exporters and the propagators. A value that cannot work stops the server, and a header's value is never shown, as it may hold a key.
- **Sentry is on once `SENTRY_DSN` is set.**
  - `send_default_pii` stays off, and the DSN is redacted from `Debug` output and from errors.
  - Each request runs with a Sentry hub of its own, so that its breadcrumbs are not mixed with another's.
  - Its issues are named after the route, tagged with the request ID, and carry the OpenTelemetry trace and span IDs. An issue leads to its trace.
- **The HTTP middleware** (`server/src/observability.rs`) follows OpenTelemetry's HTTP conventions.
  - Each request gets a server span, named `{method} {route}`. It records the route and the path, never the query string.
  - The span continues the caller's trace, from W3C Trace Context and Baggage by default.
  - A 5xx marks the span as an error.
  - Each request's duration goes into a histogram, `http.server.request.duration`, by method, route and status.
- **`docker-compose.yml` runs Grafana's otel-lgtm image locally**, under the `observability` profile. The settings for each backend are in [the guide](../guides/observability.md).

## Consequences

- **Switching costs configuration only.** Switching backends, or sending to several through a collector, is a change of environment variables. Sentry and an OTLP backend can be on together.
- **Off by default.** Nothing is exported until a project configures it. In production that is a step to take, and the guide says how.
- **What isn't built in.** gRPC, JSON over HTTP, zstd and client certificates are not, and nor is `OTEL_EXPORTER_OTLP_CERTIFICATE`. A collector covers them. On Linux, `SSL_CERT_FILE` gives the server's HTTPS clients, the exporters included, a private certificate authority.
- **Sentry's own tracing is unused.** Spans reach Sentry over OTLP, if a project sends them there.
- **A backend that does not answer loses telemetry, never requests.** The exporters retry 3 times, then drop the batch, and a warning goes to stdout.
- **Inner layers cannot record metrics.** What a use case should count must come out in what it returns, as the notification worker counts deliveries.
- **New dependencies:**
  - the OpenTelemetry crates, 0.33;
  - `tracing-opentelemetry`, 0.34;
  - `sentry`, 0.49, without OpenSSL.

  They use the reqwest and rustls already in the build.
