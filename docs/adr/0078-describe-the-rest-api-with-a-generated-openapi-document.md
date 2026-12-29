# 0078. Describe the REST API with a generated OpenAPI document

- Status: accepted
- Date: 2026-12-22
- Amends [0037](0037-what-the-api-promises-its-clients.md)
- Amended by [0170](0170-turn-apis-and-modules-on-with-switches.md): `GET /api/openapi.json` leaves out the modules that are off, and `server/openapi.json` describes them all

## Context

GraphQL has a schema that clients read and a snapshot test that shows every change to it (`server/schema.graphql`). REST had neither: no machine-readable description of the routes under `/api/v1`, so a client could not be generated, and nothing checked a REST change against [ADR 0037](0037-what-the-api-promises-its-clients.md)'s promise but review ([KI-08](../product/known-issues.md)). The services that sign in as service accounts are the clients likeliest to generate one. On 2026-12-06 the roadmap chose to generate an OpenAPI document with utoipa and utoipa-axum (#48), and #67 planned it.

At `aa2a5f7`, on 2026-12-22, the eight `api` crates served 53 paths and 73 operations under `/api/v1`, through axum's `Router::route`, and each module's `dto.rs` held the wire types that REST and GraphQL share (rule 9). #67 weighed three options: no document; one written by hand, with a test against the routes, which would drift in every field that the test does not read; or one generated from the handlers and the wire types.

## Decision

- **utoipa 6.0.0 and utoipa-axum 0.3.0 generate the document**, as OpenAPI 3.1.0, utoipa's default, which oasdiff checks in full. utoipa has the features `axum_extras`, to read the `web` extractors' arguments by their names (`Path`, `Query`, `Json`, `Bytes`), `uuid` and `preserve_order`. Not `chrono`: the wire types' times are web's `DateTime` ([ADR 0058](0058-hold-times-in-the-kernels-own-types.md)), which describes itself as an RFC 3339 `date-time`.
- **Only `shared/web`, the modules' `api` crates and `server` use them.** Both are in xtask's `FRAMEWORK_CRATES`, so `cargo xtask architecture` refuses them in an inner layer (rule 2).
- **Each module's `router` returns a `utoipa_axum::router::OpenApiRouter`**, and registers every route with `.routes(routes!(…))`, which adds the handler and its entry in the document together, from the handler's `#[utoipa::path]`. The handler's doc comment is the operation's summary and description; the wire types derive `ToSchema`, and the query structs `IntoParams`, following their serde attributes.
  - A list's `limit`, read as text so that any value out of range is `page.invalid_limit`, is described as an integer from 1 to 100, 20 by default.
  - The JSON that policies and jobs carry is `Object` and `Value`.
  - The access module mounts its handlers for a principal's roles, groups and policies at two prefixes. One `#[utoipa::path]` describes one path, so each of the seven generic handlers has two non-generic handlers, one for users and one for service accounts, 14 in all, which delegate to it and decide nothing (rule 7).
  - The upload's body, the file in any media type, and its `?name=`, are described by hand, and its body limit stays on its route (`UtoipaMethodRouterExt::layer`). Its body and the download's are a string in the `binary` format, `web::Bytes`'s schema, which OpenAPI tools read as a file: `Vec<u8>` would be an array of integers.
  - The OAuth token endpoint is described by hand: its form, HTTP Basic, OAuth's response and errors for 400, 401, 429 and 500, and the client credentials scheme with its token URL. It keeps OAuth's format, as the identity module's rules say.
- **`web::ApiConventions` adds what every operation shares**, once the modules' routes are merged: an optional `bearer` scheme on the whole document, beside the `oauth2` one, since policies decide who may call a route (rule 13), not the document; and a `default` response, the `Problem` schema as `application/problem+json`, on every operation but the token endpoint's. The error `code` is a string: the codes stay listed in the [API contract](../product/api-contract.md), not per operation.
- **`server::openapi(modules)` builds the document**, from the same routers that `App::router` takes apart with `split_for_parts`. With `APP_OPENAPI=true`, `App` writes it once, at start, and serves it at `GET /api/openapi.json`, as `application/json`, to anyone. The setting is `false` by default, as GraphQL's introspection is since [ADR 0076](0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md): a deployment that sets nothing serves no map of its API, and that path answers 404 `request.unknown_route`, as one that no route has ([THR-22](../product/threat-model.md)). #67 proposed serving it to anyone, always; off by default, a project that keeps its map private does nothing, and one that publishes it sets one variable. `.env.example` sets it `true`, for development. No viewer, such as Swagger UI, Redoc, RapiDoc or Scalar, is bundled or linked.
- **The document lists `/api/v1` only.** `/graphql` has its own schema, the probes answer a process manager rather than a client, and the document does not describe itself: all three stay routes that `split_for_parts` passes through.
- **`server/openapi.json` is the committed snapshot**, checked like `schema.graphql`: `tests/api/openapi.rs` fails when the code and the file differ, and `UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi` rewrites it. The same tests send every operation of the document, to show that it is a route; read an order and compare it with `OrderDto`; and check the token endpoint, the problems and every `limit`.
- **A route left out of the document is caught in review**: a module that calls `.route(…)` rather than `.routes(routes!(…))` serves a route the document does not have. The test counts the paths and the operations, so a route that leaves the document changes a number as well as the snapshot. A check that refuses `.route(` in `modules/*/api/src/` would catch the rest, and is left to its own pull request.
- **A deprecation shows in the document** as the operation's `deprecated: true`, beside ADR 0037's `Deprecation` and `Sunset` headers. utoipa writes it for a handler that carries Rust's own `#[deprecated]`, since `#[utoipa::path(…)]` has no argument for it; the router that names the handler in `routes!` then uses a deprecated function, which `-D warnings` refuses, so it allows `deprecated` there, with a comment that says why.
- **A second check fails a change that breaks a REST client**, in the pull request that follows this one (#67): a CI job named "REST compatibility" compares the base's `server/openapi.json` with the change's using oasdiff, pinned by its content, and passes a breaking change only when `server/openapi-breaking.md` lists it.

## Consequences

- Clients can generate code from `server/openapi.json`, or from a running server that sets `APP_OPENAPI=true`.
- A REST change shows up in review as a diff of `server/openapi.json`, as a GraphQL one does in `schema.graphql`, and fails the tests until the snapshot is rewritten.
- Each handler carries an attribute that repeats its method and path, and each wire type a derive. The route is registered from the attribute, so the two cannot differ; a typo in the path is a route that the tests and clients find.
- Nothing in the document grants access: the bearer scheme is optional, and the token endpoint takes its credentials from the form or from Basic.
- Until "REST compatibility" runs, a breaking REST change still rests on review, which the diff of `server/openapi.json` now shows: ADR 0037's "Nothing checks REST compatibility mechanically" holds for compatibility, not for the description.
- The document has its own version, the server's (`CARGO_PKG_VERSION`), so raising the workspace's version rewrites the snapshot.
- A project made from an earlier commit copies what the changelog's entry for #67 lists, and annotates its own modules' routes the same way.
