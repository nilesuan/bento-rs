# 0124. Keep a job's trace without its caller's baggage

- Status: accepted
- Date: 2026-12-23
- Amends [0017](0017-observability.md) and [0019](0019-background-jobs.md)

## Context

A request may carry its caller's trace, in `traceparent` and `tracestate`, and [`baggage`](https://www.w3.org/TR/baggage/), a header in which the caller may put any keys and values. The server reads both, since OpenTelemetry's default for `OTEL_PROPAGATORS` is [`tracecontext,baggage`](https://opentelemetry.io/docs/specs/otel/configuration/sdk-environment-variables/#general-sdk-configuration) ([ADR 0017](0017-observability.md)).

[ADR 0019](0019-background-jobs.md) has each job keep the trace of the request that queued it, so that its tries can link to it. `platform::telemetry::trace_headers` wrote down every header that the propagators made, `baggage` included. So a caller's own words went into the jobs' table or the message broker, and into `jobs.dead_jobs`, which keeps them for 90 days by default. Nothing read them there: a link holds a trace's ids, flags and `tracestate`, and no baggage. The same propagators read a job's trace back, so with `OTEL_PROPAGATORS` set to `none`, or to `baggage` alone, its tries had no link.

Alternatives, from #61:

1. **Keep storing it**, and say so in the documents, as they did.
2. **Drop `baggage` from the default.** No job would hold any, but a project that reads baggage in its requests would have to know that the server departs from OpenTelemetry's default.
3. **Keep the default, and store the trace alone.**

## Decision

- **`baggage` stays a default propagator**, as OpenTelemetry says.
- **A job keeps `traceparent` and `tracestate`, and nothing else.** `trace_headers` writes them, and `link_trace` reads them, as W3C Trace Context, whatever `OTEL_PROPAGATORS` says. That setting is about the headers of a caller's request, and what a job keeps is the server's own note to itself: with `none`, a job links to its request too.

#61 proposed the third alternative.

## Consequences

- What a caller writes in `baggage` goes into no table and no broker.
- `tracestate`, which a caller also writes, is still kept with a job, and exported with each span: up to 32 entries, whose key and value have up to 256 characters each. A trace's vendors keep their own ids and flags in it, and a link carries it.
- Jobs that an earlier release queued still link to their trace. The baggage that they hold stays while they do: a dead job's until an admin deletes it, or until `JOBS_DEAD_RETENTION_DAYS` pass, which never ends an erasure's. A dead job that an admin retries takes it along. This takes it out of the dead jobs. Run it two days after the last instance of the earlier release has stopped: the jobs that it queued may be tried for hours yet, and one that dies later brings its baggage along. If a job of yours waits longer, as one queued with `.at(when)` may, run it once that has ended. It may run again at any time: do so once each job that an admin retried before it has ended, since one that dies brings its baggage back.

  ```sql
  UPDATE jobs.dead_jobs
  SET trace = regexp_replace(trace, '^\{"baggage":"(?:[^"\\]|\\.)*",?', '{')
  WHERE trace LIKE '{"baggage":%';
  ```

  It works on the text, in which `baggage` always comes first: a caller can put a character in it that `jsonb` refuses, and one such job would stop a statement that casts them all.

- A project that wants a job to know something of its caller puts it in the job's payload, where its type says what it is.
