# 0110. Promise the names of spans, metrics and attributes, and name each process

- Status: accepted
- Date: 2026-12-23
- Amends [0017](0017-observability.md)

## Context

Dashboards, alerts and queries find what the server exports by its name. A name that changes breaks them without an error: a query for a metric that no longer comes finds nothing, and an alert on it never fires again. [ADR 0017](0017-observability.md) decides what is recorded and where it goes, not whether a later release may rename it, and [ADR 0037](0037-what-the-api-promises-its-clients.md) promises the API alone. On `main` at `570ace7`, unit tests named the spans and metrics one by one, beside the code that they would change with, and no list said which names a project may build on.

Nor did an export say which process it came from. OpenTelemetry's convention for a service [requires `service.instance.id`](https://opentelemetry.io/docs/specs/semconv/resource/service/), and the SDK does not set it. Without it, two instances write the same metric series, which OpenTelemetry's data model calls [an error state, or misbehaving system](https://opentelemetry.io/docs/specs/otel/metrics/data-model/): each counter seems to jump between the two instances' values. The template left it to each project to set.

Alternatives for the names, the last from #61:

1. **Promise nothing.** Each release may rename, and a project compares its dashboards with the changelog.
2. **Promise everything that is exported**, log messages too. A message is written for people, and would never be reworded again.
3. **Promise the names of spans and metrics, and of their attributes and the resource's**, and not the messages.

Alternatives for the process's name:

1. **Leave it to the project**, as before. Whoever forgets it finds out from wrong numbers.
2. **The host's name.** A container's is random, two processes on one host share it, and a laptop's may hold a person's name.
3. **A random UUID for each process**, which the convention recommends.

## Decision

- **The names listed under [Stable names](../product/observability-plan.md#stable-names) are promised**: of spans, metrics, attributes and resource attributes. So are each span's kind, each metric's instrument and unit, which Prometheus writes into a metric's name, each attribute's type, and the values of one that takes only a few. The list says which of OpenTelemetry's conventions each name follows, and that convention's status.
- **Nothing else is**: log messages and their fields, a histogram's buckets, what Sentry is told, and what a library adds by itself, such as `code.*` to spans and `telemetry.sdk.*` to the resource.
- **A name changes as a field of the API does** ([ADR 0037](0037-what-the-api-promises-its-clients.md)):
  - A new signal, a new attribute on a span or of the resource, or a new value of an attribute may come in any release that adds.
  - A metric or an attribute that gets another name is exported under both for at least one release, as OpenTelemetry's HTTP instrumentation did for those who asked it to while [its conventions changed](https://opentelemetry.io/docs/specs/semconv/non-normative/http-migration/). Then the old one goes.
  - The changelog says a release ahead what cannot be exported both ways: that a span gets another name or kind, that an attribute gets another type or value, that a name goes with nothing in its place, that a metric on the list gets a new attribute, or that the resource gets one that Prometheus or Loki makes a label by itself, as `service.instance.id` is. The new attribute on a metric splits each of its series, so an alert that reads one series sees only a part of what it saw, [which OpenTelemetry's conventions do not allow](https://opentelemetry.io/docs/specs/otel/versioning-and-stability/). The new label begins every series or stream anew.
  - A metric whose instrument or unit changes becomes a new metric.
  - The changelog names the old and the new each time, and marks what goes as breaking. A patch changes none, but for one case: a name or a value that gives away a secret or personal data goes at once.
  - Before 1.0.0, a minor release may do it in one step, as it may break the API, and its changelog says so.
- **A convention that changes does not change a name by itself.** One that is not stable yet may still move, and the server follows it with the same steps, if it is worth them.
- **A new name follows OpenTelemetry's convention where there is one.** Otherwise it starts with what it belongs to (`jobs.`, `identity.`), in the form of [OpenTelemetry's names](https://opentelemetry.io/docs/specs/semconv/general/naming/), but for one thing: a module's name stands there as it is, though some are plurals, which OpenTelemetry avoids before a metric's last word. `outcome`, `flow`, `request_id` and `trace_id`, which start with nothing, stay as they are, and so does `identity.attempts.refused`, whose `attempts` is a plural too.
- **A test holds the server to the list.** `server/tests/telemetry_names.rs` has it serve requests and run jobs, and compares every span, metric, attribute and listed value that comes out with the list, both ways. A test in `platform::telemetry` does so for the resource.
- **Each process exports a `service.instance.id` of its own**, a random UUID (version 4) made as it starts, the same in its traces, metrics and logs. One in `OTEL_RESOURCE_ATTRIBUTES` wins, unless it is blank.
- **Each project makes this promise for its own names too**, to whoever reads its telemetry, and may make it stronger. The template's policy is the default it inherits, as for its API.

#61 proposed the last alternative of each list.

## Consequences

- A project can build dashboards and alerts on the list, and learns from the changelog what a release changes under them.
- On spans, `http.response.status_code` and `job.attempt` become the whole numbers that the list says they are, and the HTTP convention asks of the first. The server gave `tracing-opentelemetry` unsigned numbers, which it exports as text, and the test showed it.
- From 1.0.0 on, a rename takes two releases, and the code carries both names in between.
- Whoever adds a span, a metric, an attribute or a listed value adds its row, and has the test record it. The test fails while only one of the two is done; where neither is, the review has to see it.
- The list is in `docs/product/`. A project that deletes that folder deletes the tests that read it, or moves the list.
- Each start begins new series: Prometheus makes `service.instance.id` the [`instance` label](https://prometheus.io/docs/guides/opentelemetry/), and Loki, by default, [a label of its streams](https://grafana.com/docs/loki/latest/send-data/otel/). Queries over all instances sum over it. A project that wants names it knows sets one for each process in `OTEL_RESOURCE_ATTRIBUTES`, such as the pod's, where a release makes new pods.
