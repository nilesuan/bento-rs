# 0004. REST and GraphQL are thin adapters over the same use cases

- Status: accepted
- Date: 2026-12-04
- Amended by [0154](0154-limit-what-large-answers-take.md): the server writes GraphQL's answers as JSON itself, and `async-graphql-axum` is gone
- Amended by [0227](0227-take-webhooks-from-other-systems.md): the webhooks of other systems come over REST alone, as uploads do

## Context

Projects started from this template need REST, GraphQL or both. Implementing a feature twice would make the two APIs drift. Logic in handlers would make it untestable without HTTP.

## Decision

- **axum 0.8** for HTTP and **async-graphql 7** (the latest stable major) for GraphQL. They are the most widely used options and integrate through `async-graphql-axum`.
- Each module's `api` crate exposes a REST `router(...)` and GraphQL `Query`/`Mutation` objects. All of them are thin: parse the input, call one use case, map the result.
- REST and GraphQL share the same wire types (`dto.rs`): serde and async-graphql derives on one struct, camelCase in both.
- `server` merges each module's objects into one schema with `MergedObject`. Field and type names must be unique across modules.
- The schema's SDL is committed as `server/schema.graphql`, and a test fails when it drifts, so API changes show up in review.
- The schema limits depth (10) and complexity (1000).

## Consequences

- A feature is implemented once and exposed twice with little code.
- The two APIs cannot disagree about fields or naming.
- The wire types carry both serde and async-graphql attributes.
- Cross-module GraphQL relations, such as `Order.customer: User`, are not modelled yet. They would go through contracts like any other cross-module call.
