# Architecture

bento is a **modular monolith**: one deployable binary, made of modules that are kept as separate in the code as microservices would be, but share one process and one database server. Each module follows **clean architecture**: its business rules sit at the centre and depend on nothing, and the outside world (HTTP, GraphQL, Postgres) plugs in through interfaces that the module defines. The compiler and an architecture test keep it that way.

The [decision records](adr/) explain why each of these choices was made.

## Why a modular monolith

- There is one binary to build, deploy, observe and debug. Modules call each other in-process instead of over the network.
- Module boundaries are as strict as service boundaries, so a module can later become a service. Its contract implementation is replaced by a network client, and nothing else in the system changes.
- See [ADR 0001](adr/0001-modular-monolith.md).

## Modules

| Module | Purpose | Keep it? |
| --- | --- | --- |
| `identity` | **Authentication**: sign-up, sign-in, sessions (access and refresh tokens), email verification, password reset. Passwords and tokens live here; users live in `users`. | Yes: it is the authentication most APIs need. |
| `access` | **Authorization**: IAM-style policies, the roles they are attached to, and who holds them. Decides what each caller may do. | Yes. |
| `notifications` | Sends messages for other modules: email today (SMTP), with room for SMS and push. An outbox makes delivery reliable. | Yes. |
| `users` | Who the users are: email, name. Other modules refer to users by id. | Usually; extend it. |
| `orders` | An example business module: private data, ownership, and policies with conditions. | Delete it once you have your own. |

The first three are named after what they manage, not after the verbs "authenticate" and "authorize". "Authorization" is also a reserved word in PostgreSQL, so it could not name the module's schema without quoting every query. Identity and access are the usual halves of identity and access management (IAM).

## Building blocks

| Crate | Role |
| --- | --- |
| `server` | The binary and **composition root**: wires modules to adapters, builds the router and the GraphQL schema, owns startup, shutdown and health. |
| `shared/kernel` | What every module agrees on: `AppError`/`ErrorKind`, `Actor` (who is calling), `Authorizer` (the port that decides what they may do), `Clock`, `PageRequest`. No I/O. |
| `shared/platform` | Runtime plumbing: configuration, telemetry, the Postgres pool and the migration runner. |
| `shared/web` | Transport helpers: problem-details errors, GraphQL error mapping, extractors, the caller (`CurrentActor`, `graphql_actor`). |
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

In addition, `kernel`, `contracts`, `domain` and `application` must not depend on framework or I/O crates (axum, async-graphql, sqlx, tokio, tower, lettre, …). The list is `FRAMEWORK_CRATES` in `xtask/src/architecture.rs`.

`cargo test` runs the check through `xtask/tests/architecture.rs`; `cargo xtask architecture` runs it alone. Rules live in code, not just in this document, so they cannot drift apart unnoticed.

### Dependency inversion

The domain declares what it needs, for example `UserRepository`, and infrastructure implements it. At run time a call flows outward (api → use case → port → Postgres), but every compile-time arrow points at the domain:

```mermaid
sequenceDiagram
    participant C as Client
    participant A as orders-api
    participant U as PlaceOrder (application)
    participant Z as PolicyAuthorizer (access)
    participant D as Order (domain)
    participant P as PgOrderRepository (infrastructure)
    C->>A: POST /api/v1/orders
    A->>U: execute(actor, PlaceOrderInput)
    U->>Z: authorize (through dyn Authorizer)
    Z-->>U: Ok
    U->>D: Order::place
    U->>P: insert (through dyn OrderRepository)
    P-->>U: Ok
    U-->>A: OrderView
    A-->>C: 201 Created, OrderDto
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

Every link between modules follows this pattern:

| Module | Needs (its port) | From (the contract) | Adapter |
| --- | --- | --- | --- |
| orders | `CustomerDirectory` | `users_contracts::UserDirectory` | `UsersCustomerDirectory` |
| access | `KnownUsers` | `users_contracts::UserDirectory` | `UsersKnownUsers` |
| identity | `UserAccounts` | `users_contracts::{UserDirectory, UserRegistry}` | `UsersAccounts` |
| identity | `IdentityMailer` | `notifications_contracts::Notifier` | `NotificationsIdentityMailer` |

Authorization follows the same idea one level down. `kernel::Authorizer` is a port that every module's use cases depend on, and the access module implements (`PolicyAuthorizer`); `server` hands the one instance to every module. In return, each module tells the access module what can be asked of it, its `MODULE_ACCESS`, which `server::modules::catalog()` collects. No module depends on `access`.

Contract calls carry no actor: the calling module has already decided that its caller may do what it is doing. They are synchronous, and there is no transaction across modules, so a use case that writes to two modules must survive a failure between the two writes (sign-up does; see [ADR 0008](adr/0008-identity-module.md)). Asynchronous integration events between modules are not included yet.

## Security

Authentication (who is calling) happens once per request, at the edge. Authorization (what they may do) happens in the use cases, where the data is, by evaluating the policies of the caller's roles ([ADR 0009](adr/0009-access-module.md)).

```mermaid
sequenceDiagram
    participant C as Client
    participant M as auth middleware (server)
    participant I as Authenticate (identity)
    participant H as handler or resolver
    participant U as use case
    participant Z as PolicyAuthorizer (access)
    C->>M: GET /api/v1/orders/{id}, Authorization: Bearer <access token>
    M->>I: execute(token)
    I-->>M: the user's Actor
    M->>H: request, with the Actor and the caller's address
    H->>U: execute(&actor, id)
    U->>Z: authorize_or_hide(actor, orders:GetOrder on orders:order/{id}, orders:CustomerId = ...)
    Z-->>U: allowed, or 401, 403 or the order's 404
    U-->>H: OrderView, or the error
```

### Who is calling

- **Signing in** returns an access token and a refresh token. The access token is a JWT (HS256) that lives 15 minutes and carries the user's id, so checking it needs no database query. The refresh token is a random secret, stored only as a SHA-256 hash, that buys a new pair once: using it again revokes the whole session ([ADR 0008](adr/0008-identity-module.md)).
- **The caller** is a `kernel::Actor`: anonymous, a user, or the system, which is for the command line and background jobs and is never built from a request. It also carries the caller's address, from the TCP connection or, behind a proxy, from `APP_CLIENT_IP_HEADER`. `server/src/auth.rs` resolves it and stores it in the request. Handlers take it with `web::CurrentActor`, resolvers with `web::graphql_actor(ctx)`, and pass it to the use case. A missing, invalid or expired token makes the caller anonymous instead of failing the request, so that signing in and refreshing keep working when a client sends a stale token; a 401 then carries `WWW-Authenticate: Bearer error="invalid_token"`.

### What they may do

- **Use cases decide.** Every use case that reads or changes data takes `&Actor` first and asks its `kernel::Authorizer` before doing anything else:
  - `authorizer.authorize(actor, &LIST_USERS.on(ALL_USERS))` gives a 401 (`authentication.required`) to anonymous callers and a 403 (`authorization.denied`) to users who may not;
  - `authorizer.authorize_or_hide(actor, &request, UserError::NotFound.into())` for data that belongs to someone: a caller who may not see it gets the resource's own 404, so that nobody can tell another person's data from missing data;
  - a request carries the facts that policies test: `on_order(GET_ORDER, &order)` adds the order's customer, status and total.
- **Policies** are JSON documents in the grammar of AWS IAM: who may do what to which resources, under which conditions. A policy applies to the roles it is attached to. Everything is denied unless a statement allows it, and a statement that denies it wins over any that allows it. Every signed-in user holds this one, through `authenticated`:

```json
{
  "Version": "2012-10-17",
  "Statement": [{
    "Sid": "YourOwnOrders",
    "Effect": "Allow",
    "Action": ["orders:PlaceOrder", "orders:GetOrder", "orders:ListOrders", "orders:CancelOrder"],
    "Resource": "orders:order/*",
    "Condition": { "StringEquals": { "orders:CustomerId": "${principal:Id}" } }
  }]
}
```

| Element | Holds |
| --- | --- |
| `Version` | `2012-10-17`, optional |
| `Statement` | one statement, or an array of them |
| `Sid` | optional: 1 to 128 letters and digits |
| `Effect` | `Allow` or `Deny` |
| `Action` / `NotAction` | `*` or `<module>:<Action>`, one or an array; `*` and `?` are wildcards; case-insensitive |
| `Resource` / `NotResource` | `*` or `<module>:<type>/<id>`, one or an array; wildcards, and variables such as `${principal:Id}`; case-sensitive |
| `Condition` | `{ "<operator>": { "<key>": value or values } }`, optional; every operator and key must hold |

Operators: `StringEquals`, `StringNotEquals`, `StringEqualsIgnoreCase`, `StringNotEqualsIgnoreCase`, `StringLike`, `StringNotLike`; `NumericEquals`, `NumericNotEquals`, `NumericLessThan`, `NumericLessThanEquals`, `NumericGreaterThan`, `NumericGreaterThanEquals`; the same six for `Date`; `Bool`; `IpAddress` and `NotIpAddress` (addresses or CIDR ranges); `Null`. A `ForAnyValue:` or `ForAllValues:` prefix tests keys with several values, and an `IfExists` suffix makes the condition hold when the request lacks the key. `Principal` is refused, and so are `${…}` variables in actions.

| Condition key | Value |
| --- | --- |
| `principal:Id` | the caller's user id; absent for anonymous callers |
| `principal:Role` | every role the caller holds, implicit ones included |
| `request:CurrentTime` | the time of the request |
| `request:SourceIp` | the caller's address, when it is known |
| `orders:CustomerId` | the customer whose order it is, whose orders are listed, or who places one |
| `orders:Status` | `PLACED` or `CANCELLED` |
| `orders:TotalCents` | the order's total, in cents |
| `access:PolicyName` | the policy being attached to or detached from a role |

The first four are global: the authorizer sets them, and a use case cannot forge them.

| Module | Actions | Resources |
| --- | --- | --- |
| `users` | `GetUser`, `ListUsers` | `users:user/<id>` |
| `orders` | `PlaceOrder`, `GetOrder`, `ListOrders`, `CancelOrder` | `orders:order/<id>` |
| `access` | `ListPolicies`, `GetPolicy`, `PutPolicy`, `DeletePolicy`, `ListRoles`, `PutRole`, `DeleteRole`, `AttachRolePolicy`, `DetachRolePolicy`, `AssignRole`, `RevokeRole`, `ListUserRoles` | `access:policy/<name>`, `access:role/<name>`; `ListUserRoles` acts on `users:user/<id>` |

- **Modules declare what they can be asked.** Each module lists its actions, resource types and condition keys, and the policies it ships, in `domain/src/authorization.rs` (`MODULE_ACCESS`), with the policy documents in `domain/policies/`. A policy is checked against these lists when it is written: an unknown action, resource type or condition key is a 422 (`access.invalid_policy`) that names the statement.
- **Roles** are held by users. Every signed-in user also holds `authenticated`, and every caller without a token `anonymous`; nobody can be given or lose these two.

| Role | Held by | Policies |
| --- | --- | --- |
| `admin` | users given it | `AdministratorAccess` (everything) |
| `support` | users given it | `UsersReadOnlyAccess`, `OrdersReadOnlyAccess` |
| `authenticated` | every signed-in user | `AccessSelfService`, `UsersSelfService`, `OrdersSelfService` |
| `anonymous` | every caller without a token | none |

| Built-in policy | Allows |
| --- | --- |
| `AdministratorAccess` | everything |
| `AccessReadOnlyAccess` | reading policies, roles and who holds them (attached to no role) |
| `AccessSelfService` | reading your own roles |
| `UsersSelfService` | reading yourself |
| `UsersReadOnlyAccess` | reading and listing any user |
| `OrdersSelfService` | placing, reading, listing and cancelling your own orders |
| `OrdersReadOnlyAccess` | reading and listing any order |
| `OrdersFullAccess` | everything with any order (attached to no role) |

- **Built-ins come from the code.** At startup, `InstallBuiltIns` creates the built-in roles and policies that are new, updates those the code changed, and detaches and deletes policies the code dropped. The API cannot change or delete them. Admins create their own roles and policies, and attach any policy to any role, through `/api/v1/policies` and `/api/v1/roles` or GraphQL.
- **Changes apply at once.** The authorizer reads the caller's roles and policies on each request, so giving or taking a role, or changing a policy, applies from the caller's next request.
- **Whoever may write a policy decides what its roles allow.** A role follows the current document of each policy attached to it, as in AWS IAM, and `PutPolicy` checks who may write the policy's name, not what its new statements grant. Give `access:PutPolicy` on a policy that is attached to a role only to someone you would let attach any policy to that role.
- **The first admin** is made from the command line: `bento grant-role <email> admin` (`cargo run -p server -- grant-role …` in development). If admins lock themselves out, `bento attach-policy admin AdministratorAccess` or `bento detach-policy admin <policy>` is the way back.

## Notifications

Other modules send messages through `notifications_contracts::Notifier`. Sending does not talk to a mail server: it adds a row to the module's outbox (`notifications.notifications`). A worker in `bento serve` (`server/src/worker.rs`) delivers what is due every 5 seconds:

- A failed delivery is retried after 1, 2, 4, 8 minutes, up to 5 attempts, then marked failed. Errors the server reports as permanent (an unknown mailbox) fail at once.
- Each batch is claimed with `FOR UPDATE SKIP LOCKED` and a 5-minute lease, so several instances can run workers side by side, and a notification held by a worker that crashed is retried when its lease ends.
- Delivery is at least once: a crash between sending and recording can send an email twice.

Email goes out through SMTP (`MAIL_TRANSPORT=smtp`), which is Mailpit in development (`docker compose up -d`, inbox at <http://localhost:8025>), or is written to the log (`MAIL_TRANSPORT=log`). A notification has a channel (`Message::Email` today); SMS or push is a new channel, a sender port and an adapter ([ADR 0010](adr/0010-notifications-module.md)).

## Composition root

`server` is the only crate that sees everything:

- `src/modules.rs` builds every use case with concrete adapters: `Modules::postgres(pool, email, settings, clock)` in production, `Modules::in_memory(email, clock)` for tests and demos. Both install the built-in roles and policies. `catalog()` collects what each module can be asked (`MODULE_ACCESS`), and `migrators()` lists each module's migrations.
- `src/app.rs` mounts each module's REST router, `/graphql` and the health probes, and adds middleware.
- `src/auth.rs` is the middleware that turns a request's access token and address into its `Actor`.
- `src/graphql.rs` merges each module's query and mutation objects into one schema (`MergedObject`).
- `src/worker.rs` delivers queued notifications in the background.
- `src/main.rs` reads configuration, connects and migrates, then serves (`bento`), only migrates (`bento migrate`), gives a user a role (`bento grant-role <email> <role>`), or attaches a policy to a role or detaches it (`bento attach-policy <role> <policy>`, `bento detach-policy <role> <policy>`).

## Data

- **PostgreSQL, one schema per module.** A module's tables and its migration history (`<module>._sqlx_migrations`) live in its own schema, configured in `infrastructure/sqlx.toml`. Migration versions never collide across modules.
- **No cross-module joins or foreign keys.** A module refers to another module's data by id only (`orders.customer_id`) and asks the owner through its contract.
- **Migrations** are SQL files in `infrastructure/migrations/`, embedded into the binary at compile time (`sqlx::migrate!`). They are applied at startup (`DATABASE_RUN_MIGRATIONS=true`) or with `bento migrate`, in the order given by `server::migrators()`.
- **Runtime-checked queries** (`sqlx::query_as` and `FromRow`), so building never needs a database. Postgres tests cover the SQL. See [ADR 0005](adr/0005-postgres-schema-per-module.md).
- **Time** comes from `Clock`. `SystemClock` truncates to microseconds, Postgres' precision, so values survive a round trip.
- **Identity stores hashes.** Passwords use Argon2id; refresh and email-link tokens use SHA-256. The notifications outbox retains complete email bodies, including verification and reset links, even after delivery. Anyone with access to those bodies can use an unexpired, unused link.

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

Two codes come from the kernel and appear everywhere: `authentication.required` (401: sign in first) and `authorization.denied` (403: no policy allows it, or one denies it, as `detail` says). A 401 response carries `WWW-Authenticate: Bearer`.

## HTTP surface

| Method | Path | Caller: the action, and who the built-in policies allow it | |
| --- | --- | --- | --- |
| `POST` | `/api/v1/auth/sign-up` | anyone | Create an account and sign in (201) |
| `POST` | `/api/v1/auth/sign-in` | anyone | Start a session |
| `POST` | `/api/v1/auth/refresh` | anyone | Exchange a refresh token for new tokens |
| `POST` | `/api/v1/auth/sign-out` | anyone | End a session (204) |
| `POST` | `/api/v1/auth/verify-email` | anyone | Confirm an email address with the emailed token (204) |
| `POST` | `/api/v1/auth/resend-verification` | signed in | Email a new verification link (204) |
| `POST` | `/api/v1/auth/request-password-reset` | anyone | Email a reset link, if the address has an account (always 202) |
| `POST` | `/api/v1/auth/reset-password` | anyone | Set a new password with the emailed token (204) |
| `GET` | `/api/v1/users/me` | signed in | The caller |
| `GET` | `/api/v1/users/{id}` | `users:GetUser`: yourself | Get a user |
| `GET` | `/api/v1/users?limit&offset` | `users:ListUsers` | List users |
| `GET` | `/api/v1/policies` | `access:ListPolicies` | List policies |
| `GET` | `/api/v1/policies/{name}` | `access:GetPolicy` | Get a policy |
| `PUT` | `/api/v1/policies/{name}` | `access:PutPolicy` | Create a policy, or replace its description and document |
| `DELETE` | `/api/v1/policies/{name}` | `access:DeletePolicy` | Delete a policy that no role uses (204) |
| `GET` | `/api/v1/roles` | `access:ListRoles` | List roles and their policies |
| `PUT` | `/api/v1/roles/{role}` | `access:PutRole` | Create a role, or change its description |
| `DELETE` | `/api/v1/roles/{role}` | `access:DeleteRole` | Delete a role; its holders lose it (204) |
| `PUT` | `/api/v1/roles/{role}/policies/{policy}` | `access:AttachRolePolicy` | Attach a policy to a role (204) |
| `DELETE` | `/api/v1/roles/{role}/policies/{policy}` | `access:DetachRolePolicy` | Detach it (204) |
| `GET` | `/api/v1/users/{id}/roles` | `access:ListUserRoles`: yours | A user's roles |
| `PUT` | `/api/v1/users/{id}/roles/{role}` | `access:AssignRole` | Give a user a role (204) |
| `DELETE` | `/api/v1/users/{id}/roles/{role}` | `access:RevokeRole` | Take it away (204) |
| `POST` | `/api/v1/orders` | `orders:PlaceOrder`: for yourself | Place an order for the caller |
| `GET` | `/api/v1/orders?customerId&limit&offset` | `orders:ListOrders`: yours | List a customer's orders (the caller's by default) |
| `GET` | `/api/v1/orders/{id}` | `orders:GetOrder`: yours | Get an order |
| `POST` | `/api/v1/orders/{id}/cancel` | `orders:CancelOrder`: yours | Cancel an order |
| `POST` | `/graphql` | as above, per field | GraphQL queries and mutations |
| `GET` | `/graphql` | anyone | GraphiQL |
| `GET` | `/health/live` | anyone | Liveness: the process is up |
| `GET` | `/health/ready` | anyone | Readiness: Postgres answers |

Token responses (sign-up, sign-in, refresh) carry `Cache-Control: no-store`.

Middleware, outermost first: a request ID (`x-request-id`, generated when absent and echoed in the response), a tracing span per request that includes the request ID, a timeout (`APP_REQUEST_TIMEOUT_SECS`, answered with 503), and the resolution of the caller from the access token (`server/src/auth.rs`).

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
| `APP_WEB_URL` | `http://localhost:3000` | The web app that links in emails point to (`/verify-email?token=…`, `/reset-password?token=…`) |
| `APP_CLIENT_IP_HEADER` | unset | Behind a reverse proxy, the header it puts the client's address in (`X-Forwarded-For`); the rightmost address is used. Unset, the caller is the TCP peer. Policies test it as `request:SourceIp`. Set it only when the server can be reached through that proxy alone, and the proxy always sets or appends the header: the server does not check who sent it. One proxy only: behind a chain of two that each append, the rightmost address is the first proxy's, and every client would share it. Have the outer proxy set the header and the inner one pass it on, or the inner one replace it |
| `AUTH_JWT_SECRET` | required | Signs access tokens: at least 32 bytes, secret, the same on every instance (`openssl rand -base64 48`). The one in `.env.example` is public, and the server refuses it unless `APP_HOST` is a loopback address |
| `AUTH_JWT_ISSUER` | `bento` | The `iss` claim of access tokens |
| `AUTH_ACCESS_TOKEN_TTL_SECS` | `900` | Access-token lifetime, and so how long a token keeps working after its session is signed out |
| `AUTH_REFRESH_TOKEN_TTL_SECS` | `2592000` | How long a session lasts unused (30 days) |
| `MAIL_TRANSPORT` | `smtp` | `smtp`, or `log` to write emails to the log instead |
| `MAIL_SMTP_URL` | `smtp://localhost:1025` | The SMTP server (Mailpit in development); `smtps://user:password@host:465` for a provider |
| `MAIL_FROM` | `no-reply@example.com` | The sender, such as `Shop <no-reply@shop.example>` |
| `RUST_LOG` | `info,sqlx::postgres::notice=warn` | Log filter (`EnvFilter` syntax) |
| `LOG_FORMAT` | `pretty` | `pretty` or `json` (the Docker image uses `json`) |

## Not included (yet)

These are deliberate gaps, each a good first decision record and pull request:

- Rate limiting, which the sign-in, sign-up and password-reset endpoints need before they face the internet, and CORS.
- Signing in with other providers (OAuth, OpenID Connect), multi-factor authentication, account lockout, and changing an email address.
- SMS and push notifications (the channel and sender ports are ready for them), and email templates in HTML.
- Deleting old rows: expired tokens and delivered notifications are kept for now.
- Asynchronous integration events between modules.
- An OpenAPI document for the REST API.
- Metrics and OpenTelemetry export (tracing is in place).
