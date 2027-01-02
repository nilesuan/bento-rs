# 0111. Give each GraphQL operation a span and a duration of its own

- Status: accepted
- Date: 2026-12-23
- Amends [0017](0017-observability.md)
- Amended by [0154](0154-limit-what-large-answers-take.md): the server also fails an operation whose answer finds no room, with `request.at_capacity`, and the `error.type` of a mutation that ran, and whose answer is left out, is the `cause` of that
- Amended by [0248](0248-answer-503-while-the-database-is-busy.md): the server also fails an operation that gives up on a busy database, with `request.server_busy`

## Context

[ADR 0017](0017-observability.md) gives each HTTP request a span and a duration, by method, route and status. That says little of a GraphQL request. Every one is `POST /graphql`, it may hold a batch of ten operations, and it answers 200 when they fail, with the errors in its body. So the request's metric counted a failed operation as a success, and neither signal could tell slow mutations from fast queries ([KI-10](../product/known-issues.md)). On `main` at `570ace7`, when the server failed an operation, the log said so and the request's span was an error, since the error was logged inside it, but neither said which operation. Nothing said that one was refused, such as with `authorization.denied`.

OpenTelemetry has [a convention for GraphQL's spans](https://opentelemetry.io/docs/specs/semconv/graphql/graphql-spans/), whose status is Development, and none for metrics.

Alternatives for what records an operation:

1. **async-graphql's `Tracing` extension.** It records the query with the variables' values in it, but for those of inputs marked `#[graphql(secret)]`. No input of the template is, and a project that forgot the mark once would export passwords.
2. **async-graphql's `OpenTelemetry` extension.** Version 7.2.1 needs `opentelemetry` 0.27, and this workspace uses 0.33.
3. **An extension of the template's own.**

Alternatives for the kind of the span:

1. **Server**, as the convention says.
2. **Internal**, as OpenTelemetry's own [instrumentation of graphql-java](https://explorer.opentelemetry.io/java-agent/instrumentation/graphql-java-20.0.md) has it.

## Decision

- **Each operation is a span inside its request's**, so a batch of three has three. An extension of the template's own makes it, `ObservedOperations` in `server/src/graphql_telemetry.rs`.
  - As the convention says, its name is the operation's type, `query` or `mutation`, or `GraphQL Operation` where the query does not parse or does not say which of its operations to run, and it has `graphql.operation.type` and `graphql.operation.name`.
  - Its kind is internal. The request's span is the server span already, and backends count requests by their server spans: one that holds ten operations would count as eleven.
  - It is an error when the server failed the operation, and so is its request's span, as on a 5xx, although the answer is 200: whoever counts the requests that the server failed by their spans still counts this one. Both are marked as soon as a field fails, so a request that is cut short later counts too. An error that only the operation's answer shows, such as the inner error of a nullable value, marks them once the operation ends. What the caller got wrong marks neither.
- **Each operation is measured in `api.graphql.operation.duration`**, a histogram in seconds, by `graphql.operation.type` and, when it failed, by `error.type`. It counts operations as well as it times them, as `http.server.request.duration` counts requests, and has the same buckets. Its name starts with `api.`, since OpenTelemetry [advises against](https://opentelemetry.io/docs/specs/semconv/general/naming/) names of one's own that start with one of its namespaces, such as `graphql.`.
- **`error.type` is the stable code of the operation's error**, its `extensions.reason`, such as `users.email_taken`. An operation's fields can fail apart. An error of the server's then comes before one of the caller's, and otherwise the first counts. An error that async-graphql makes has no code, such as one for a query that does not parse: it is `_OTHER`, [OpenTelemetry's value](https://opentelemetry.io/docs/specs/semconv/registry/attributes/error/) for an error without a name.
- **The operation's name is on the span alone.** The client chooses it, and each name on a metric would make a series.
- **The query and its variables are never recorded.** Callers send passwords and tokens in both. The convention has an attribute for the query, `graphql.document`, which is opt-in.

#61 proposed the extension, the attributes and what is left out. The kind, the metric's name, the order of the errors and when a span is an error are decided here.

## Consequences

- A failed operation is counted, although its request answers 200. An alert on what the server itself fails over GraphQL asks for `error.type` `internal`.
- A request that is refused before its operations run, such as one past a limit (413), has the request's signals alone. One that is cut short, by its timeout or by a caller that leaves, ends the spans of its unfinished operations without an `error.type`, and they are not measured; the 503 that a timeout answers counts the request. One whose resolver panics gets no answer: its operation's span ends in the same way, and neither is measured.
- No field has a span or a duration, so telemetry does not say which field of an operation is slow.
- A client's name for its operation is exported as the client wrote it: up to 1,024 letters, digits and underscores (`MAX_NAME_BYTES`).
- The convention may still change its names. The server then follows it as [ADR 0110](0110-promise-the-names-of-spans-metrics-and-attributes.md) says.
