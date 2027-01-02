# 0006. One error model with stable codes

- Status: accepted
- Date: 2026-12-04
- Extended by [0011](0011-file-storage.md): the `TooLarge` kind (HTTP 413)
- Amended by [0034](0034-delivery-errors.md): `EmailSender::send` returns `DeliveryError`, which never reaches a client
- Extended by [0038](0038-limit-attempts.md): the `TooManyRequests` kind (HTTP 429 with `Retry-After`, GraphQL `TOO_MANY_REQUESTS` with `retryAfter`)
- Amended by [0248](0248-answer-503-while-the-database-is-busy.md): an internal error that says that a wait for a database or for the job queue was given up is answered with 503 `request.server_busy`, and logged as no `ERROR`

## Context

Errors cross every layer and two transports. Without one model, each handler invents its own status codes and messages, clients parse message strings, and internal details leak into responses.

## Decision

- Every port and use case returns `kernel::AppError`: a kind (`Validation`, `NotFound`, `Conflict`, `Unauthorized`, `Forbidden`, `Internal`), a stable code, and a message.
- Codes look like `<module>.<snake_case>` (`users.email_taken`). Each module's domain error enum defines its codes in one place, its `From<…Error> for AppError` impl. Codes are part of the API: once shipped, they are never changed or reused.
- REST renders errors as RFC 9457 problem details (`application/problem+json`) with an extra `code` field. GraphQL puts the same information in `extensions.code` (Apollo-style) and `extensions.reason` (our code). Both mappings live in `shared/web`.
- Malformed requests use the same format (`request.invalid_body`, `request.invalid_path`, `request.invalid_query`). That is why the api crates use `web::{Json, Path, Query}`.
- `AppError::internal(source)` keeps the source for the logs. Clients only see "internal error". Logging happens once, at the edge.

## Consequences

- Clients can branch on codes reliably, and the codes are greppable across the codebase.
- Errors are consistent between REST and GraphQL.
- Nothing internal leaks by accident: `Display` shows only the message.
- Domain errors need a small `From` impl, and resolvers need an explicit `.map_err(graphql_error)`.
