# Architecture

bento is a **modular monolith**: one deployable binary, made of modules that are kept as separate in the code as microservices would be, but share one process and one database server. Each module follows **clean architecture**: its business rules sit at the centre and depend on nothing, and the outside world (HTTP, GraphQL, Postgres) plugs in through interfaces that the module defines. The compiler and an architecture test keep it that way.

The [decision records](adr/) explain why each of these choices was made.

## Why a modular monolith

- There is one binary to build, deploy, observe and debug. Modules call each other in-process instead of over the network.
- Module boundaries are as strict as service boundaries, so a module can later become a service. Its contract implementation is replaced by a network client, and nothing else in the system changes.
- See [ADR 0001](adr/0001-modular-monolith.md).

## Building blocks

| Crate | Role |
| --- | --- |
| `server` | The binary and **composition root**: wires modules to adapters, builds the router and the GraphQL schema, owns startup, shutdown and health. |
| `shared/kernel` | What every module agrees on: `AppError`/`ErrorKind`, `Clock`, `PageRequest`. No I/O. |
| `shared/platform` | Runtime plumbing: configuration, telemetry, the Postgres pool and the migration runner. |
| `shared/web` | Transport helpers: problem-details errors, GraphQL error mapping, extractors. |
| `modules/<m>/contracts` | The module's public interface: traits and plain data types. Optional. |
| `modules/<m>/domain` | Entities, value objects, rules, domain errors, and the **ports** (traits) the domain needs. |
| `modules/<m>/application` | Use cases. They orchestrate the domain through ports. |
| `modules/<m>/infrastructure` | **Adapters** that implement the ports: Postgres, in-memory, other modules' contracts. Owns the migrations. |
| `modules/<m>/api` | Transport adapters: REST routes and GraphQL resolvers. |
| `xtask` | Repository tooling: the architecture check and `rename`. |

## The dependency rule

Compile-time dependencies point inward, towards the domain:

```mermaid
flowchart LR
    server["server<br/>(composition root)"]
    subgraph module["a module"]
        api["api<br/>REST + GraphQL"] --> application["application<br/>use cases"]
        application --> domain["domain<br/>entities, rules, ports"]
        application --> contracts["contracts<br/>public interface"]
        infrastructure["infrastructure<br/>Postgres, in-memory"] --> domain
    end
    server --> api
    server --> application
    server --> infrastructure
```

What each crate may depend on (normal dependencies; tests may use anything):

| Crate | May depend on these workspace crates |
| --- | --- |
| `shared/kernel` | none |
| `shared/platform`, `shared/web` | `kernel` |
| `<m>/contracts` | `kernel` |
| `<m>/domain` | `kernel` |
| `<m>/application` | `kernel`, its own `domain` and `contracts` |
| `<m>/infrastructure` | `kernel`, `platform`, its own `domain`, **other** modules' `contracts` |
| `<m>/api` | `kernel`, `web`, its own `application` |
| `server` | anything |
| `xtask` | none |

In addition, `kernel`, `contracts`, `domain` and `application` must not depend on framework or I/O crates (axum, async-graphql, sqlx, tokio, tower, …). The list is `FRAMEWORK_CRATES` in `xtask/src/architecture.rs`.

`cargo test` runs the check through `xtask/tests/architecture.rs`; `cargo xtask architecture` runs it alone. Rules live in code, not just in this document, so they cannot drift apart unnoticed.

### Dependency inversion

The domain declares what it needs, for example `UserRepository`, and infrastructure implements it. At run time a call flows outward (api → use case → port → Postgres), but every compile-time arrow points at the domain:

```mermaid
sequenceDiagram
    participant C as Client
    participant A as users-api
    participant U as RegisterUser (application)
    participant D as Email, User (domain)
    participant P as PgUserRepository (infrastructure)
    C->>A: POST /api/v1/users
    A->>U: execute(RegisterUserInput)
    U->>D: Email::parse, User::register
    U->>P: find_by_email, insert (through dyn UserRepository)
    P-->>U: Ok
    U-->>A: UserView
    A-->>C: 201 Created, UserDto
```

That inversion is what lets the use cases run against in-memory adapters in tests, and lets Postgres be swapped out without touching business code. Ports are `#[async_trait]` traits with `Send + Sync` supertraits, passed as `Arc<dyn Port>` ([ADR 0002](adr/0002-layers-as-crates.md)).

## Talking to another module

Modules never use each other's internals. When orders needs to know whether a customer exists:

```mermaid
flowchart LR
    od["orders-domain<br/>CustomerDirectory (port)"]
    oa["orders-application<br/>PlaceOrder"] --> od
    oi["orders-infrastructure<br/>UsersCustomerDirectory"] --> od
    oi --> uc["users-contracts<br/>UserDirectory"]
    ua["users-application<br/>UserDirectoryService"] --> uc
```

1. `users-contracts` publishes `UserDirectory` and `UserSummary`: plain data, no domain types.
2. `users-application` implements it (`UserDirectoryService`).
3. `orders-domain` states its own need in its own terms: `CustomerDirectory::exists`.
4. `orders-infrastructure` implements that port on top of the users contract (`UsersCustomerDirectory`).
5. `server/src/modules.rs` connects them.

The coupling is a single adapter. Users can change its internals freely; orders keeps its own vocabulary; and if users ever becomes a separate service, only `UsersCustomerDirectory` changes. See [ADR 0003](adr/0003-modules-communicate-through-contracts.md).

These calls are synchronous. Asynchronous integration events (with an outbox) are not included yet.

## Composition root

`server` is the only crate that sees everything:

- `src/modules.rs` builds every use case with concrete adapters: `Modules::postgres(pool, clock)` in production, `Modules::in_memory(clock)` for tests and demos. `migrators()` lists each module's migrations.
- `src/app.rs` mounts each module's REST router, `/graphql` and the health probes, and adds middleware.
- `src/graphql.rs` merges each module's query and mutation objects into one schema (`MergedObject`).
- `src/main.rs` reads configuration, connects, migrates and serves.

## Data

- **PostgreSQL, one schema per module.** A module's tables and its migration history (`<module>._sqlx_migrations`) live in its own schema, configured in `infrastructure/sqlx.toml`. Migration versions never collide across modules.
- **No cross-module joins or foreign keys.** A module refers to another module's data by id only (`orders.customer_id`) and asks the owner through its contract.
- **Migrations** are SQL files in `infrastructure/migrations/`, embedded into the binary at compile time (`sqlx::migrate!`). They are applied at startup (`DATABASE_RUN_MIGRATIONS=true`) or with `bento migrate`, in the order given by `server::migrators()`.
- **Runtime-checked queries** (`sqlx::query_as` and `FromRow`), so building never needs a database. Postgres tests cover the SQL. See [ADR 0005](adr/0005-postgres-schema-per-module.md).
- **Time** comes from `Clock`. `SystemClock` truncates to microseconds, Postgres' precision, so values survive a round trip.

## Errors

One error type, `kernel::AppError`, flows from ports through use cases to the transports. It carries a kind, a stable code (`users.email_taken`) and a message ([ADR 0006](adr/0006-one-error-model.md)).

| `ErrorKind` | HTTP | GraphQL `extensions.code` |
| --- | --- | --- |
| `Validation` | 422 | `BAD_USER_INPUT` |
| `NotFound` | 404 | `NOT_FOUND` |
| `Conflict` | 409 | `CONFLICT` |
| `Unauthorized` | 401 | `UNAUTHENTICATED` |
| `Forbidden` | 403 | `FORBIDDEN` |
| `Internal` | 500 | `INTERNAL_SERVER_ERROR` |

REST errors are [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem details (`application/problem+json`):

```json
{
  "type": "about:blank",
  "title": "Conflict",
  "status": 409,
  "detail": "a user with this email already exists",
  "code": "users.email_taken"
}
```

GraphQL errors carry the same information in `extensions`: `{ "code": "CONFLICT", "reason": "users.email_taken" }`.

Malformed requests are rejected in the same format: `request.invalid_body`, `request.invalid_path`, `request.invalid_query`, and `page.invalid_limit`. Internal errors are logged with their source at the edge (`shared/web`); clients only ever see "internal error".

## HTTP surface

| Method | Path | |
| --- | --- | --- |
| `POST` | `/api/v1/users` | Register a user |
| `GET` | `/api/v1/users?limit&offset` | List users |
| `GET` | `/api/v1/users/{id}` | Get a user |
| `POST` | `/api/v1/orders` | Place an order |
| `GET` | `/api/v1/orders?customerId&limit&offset` | List a customer's orders |
| `GET` | `/api/v1/orders/{id}` | Get an order |
| `POST` | `/api/v1/orders/{id}/cancel` | Cancel an order |
| `POST` | `/graphql` | GraphQL queries and mutations |
| `GET` | `/graphql` | GraphiQL |
| `GET` | `/health/live` | Liveness: the process is up |
| `GET` | `/health/ready` | Readiness: Postgres answers |

Middleware, outermost first: a request ID (`x-request-id`, generated when absent and echoed in the response), a tracing span per request that includes the request ID, and a timeout (`APP_REQUEST_TIMEOUT_SECS`, answered with 503).

The GraphQL schema limits query depth (10) and complexity (1000). Its SDL is committed as `server/schema.graphql`. A test fails when the code and the file disagree, so every API change is visible in review.

## Configuration

Environment variables, read once at startup by `platform::config` (a `.env` file is loaded in development):

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_URL` | required | Postgres connection string |
| `DATABASE_MAX_CONNECTIONS` | `10` | Pool size |
| `DATABASE_RUN_MIGRATIONS` | `true` | Apply pending migrations at startup |
| `APP_HOST` | `127.0.0.1` | Bind address (the Docker image uses `0.0.0.0`) |
| `APP_PORT` | `8080` | Bind port |
| `APP_REQUEST_TIMEOUT_SECS` | `30` | Per-request timeout |
| `RUST_LOG` | `info,sqlx::postgres::notice=warn` | Log filter (`EnvFilter` syntax) |
| `LOG_FORMAT` | `pretty` | `pretty` or `json` (the Docker image uses `json`) |

## Not included (yet)

These are deliberate gaps, each a good first decision record and pull request:

- Authentication and authorization (`ErrorKind::Unauthorized` and `Forbidden` are ready).
- Asynchronous integration events between modules, with an outbox.
- An OpenAPI document for the REST API.
- Metrics and OpenTelemetry export (tracing is in place).
- CORS and rate limiting.
