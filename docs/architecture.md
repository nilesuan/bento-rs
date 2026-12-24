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
| `identity` | **Authentication**: sign-up, sign-in, sessions (access and refresh tokens), email verification, password reset; and service accounts, which programs sign in as, with a client secret. Or an identity provider keeps the accounts (Firebase, Auth0, Cognito, Entra ID, Okta, Keycloak), and identity checks its tokens. Passwords, tokens, service accounts and links to providers live here; users live in `users`. | Yes: it is the authentication most APIs need. |
| `access` | **Authorization**: IAM-style policies; the roles, groups, users and service accounts they are attached to; who holds each role, and who is in each group. Decides what each caller may do. | Yes. |
| `features` | **Feature flags**: which features are released, and to whom: everyone, a share of users or named users. Every feature is off until an admin turns it on. | Yes. |
| `notifications` | Sends messages for other modules: email today, over SMTP or through a provider's API (Amazon SES, Mailgun, Mailchimp Transactional, SendGrid, Postmark, Resend), with room for SMS and push. An outbox makes delivery reliable. | Yes. |
| `files` | Files that users upload and download. Records live in Postgres; contents live in a directory or in S3 (`FILES_STORAGE`), behind a port. | Yes, if you store files; delete it otherwise. |
| `jobs` | **Background jobs**: work that modules queue through `kernel::Jobs`, which a worker runs with a timeout, tries again after longer and longer waits, and keeps for admins to retry or delete when it dies. Jobs wait in Postgres, SQS or RabbitMQ (`JOBS_QUEUE`), behind a port; dead jobs, and the keys that jobs are unique by, stay in Postgres. | Yes. |
| `audit` | **One list of who changed what, and when**, for admins: every module's records of changes, merged, the newest first ([ADR 0047](adr/0047-one-list-of-every-modules-changes.md)). It holds no data: each module keeps its own records. | Yes. |
| `users` | Who the users are: email, name. Other modules refer to users by id. Deleting a user erases what every module holds about them ([Erasing a user](#erasing-a-user)). | Usually; extend it. |
| `orders` | An example business module: private data, ownership, and policies with conditions. | Delete it once you have your own. |

The first three are named after what they manage, not after the verbs "authenticate" and "authorize". "Authorization" is also a reserved word in PostgreSQL, so it could not name the module's schema without quoting every query. Identity and access are the usual halves of identity and access management (IAM).

## Building blocks

| Crate | Role |
| --- | --- |
| `server` | The binary and **composition root**: wires modules to adapters, bridges modules to each other, builds the router and the GraphQL schema, owns startup, shutdown and health. |
| `shared/kernel` | What every module agrees on: `AppError`/`ErrorKind`, `Actor` (who is calling), `Authorizer` (the port that decides what they may do), `FeatureFlags` (the port that says which features are on for them), `Jobs` and `JobHandler` (the port that queues background jobs, and what runs them), `UserEraser` (what each module erases when a user is deleted), `ChangeRecords` (each module's records of changes, which the audit module merges), `Clock`, `Timestamp` and `TimeDelta` (a time in UTC and a span of time), and the pages of lists (`PageRequest`, `Page`, `Cursor`). No I/O. |
| `shared/platform` | Runtime plumbing: configuration, telemetry (stdout, OpenTelemetry, Sentry), each module's database (a writer and a reader) and cache (the `Cache` port, in memory or Redis), and the migration runner. |
| `shared/web` | Transport helpers: problem-details errors, GraphQL error mapping, extractors, the caller (`CurrentActor`, `graphql_actor`), the `DateTime` scalar of a DTO's time, and the `Costly` guard. |
| `modules/<m>/contracts` | What the module offers other modules: traits and plain data types, which only `server`'s bridges use. Optional. |
| `modules/<m>/domain` | Entities, value objects, rules, domain errors, and the **ports** (traits) the domain needs. |
| `modules/<m>/application` | Use cases. They orchestrate the domain through ports. |
| `modules/<m>/infrastructure` | **Adapters** that implement the ports: Postgres, in-memory, S3, caches. Owns the migrations. |
| `modules/<m>/api` | Transport adapters: REST routes and GraphQL resolvers. |
| `xtask` | Repository tooling: the checks, `rename`, and the commands that write a module, a use case or a migration. |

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

What each crate may depend on (normal dependencies; a test may use any crate of its own module, and the shared ones):

| Crate | May depend on these workspace crates |
| --- | --- |
| `shared/kernel` | none |
| `shared/platform`, `shared/web` | `kernel` |
| `<m>/contracts` | `kernel` |
| `<m>/domain` | `kernel` |
| `<m>/application` | `kernel`, its own `domain` and `contracts` |
| `<m>/infrastructure` | `kernel`, `platform`, its own `domain` |
| `<m>/api` | `kernel`, `web`, its own `application` |
| `server` | anything |
| `xtask` | none |

No crate of a module depends on a crate of another module, not even as a dev-dependency: a module builds and tests on its own. Only `server` sees every module, and connects them ([Talking to another module](#talking-to-another-module)).

In addition, `kernel`, `contracts`, `domain` and `application` must not depend on framework or I/O crates (axum, async-graphql, sqlx, tokio, tower, lettre, redis, …). Their code and build scripts use only the external crates on `INNER_CRATES`, in `xtask/src/architecture.rs`, each listed with what it is for, so that a crate nobody thought of is refused too. A crate on `FRAMEWORK_CRATES` is refused with the message that it brings I/O or a framework, and any other with one that says how a crate joins `INNER_CRATES`: in the pull request that needs it, if it does no I/O and brings no framework, itself or through the crates it brings ([ADR 0082](adr/0082-list-the-external-crates-that-inner-layers-may-use.md)). A test may use any external crate.

Nor may they do I/O through std, which that check cannot see, since std is no dependency. An ast-grep rule, [`no-std-io-in-inner-layers`](../ast-grep/rules/no-std-io-in-inner-layers.yml), refuses it in their `src/`: files, processes, the environment, sockets, the lookup of a host's addresses, the standard streams, `println!` and its kin, all of `std::os`, and the methods by which a `Path` asks the file system, such as `path.exists()` ([ADR 0107](adr/0107-refuse-stds-own-io-in-inner-layers.md) lists them). What does no I/O passes, such as `IpAddr`, `io::Error` and a `Path` as a value, and so does test code. The rule reads names as they are written, so a review looks for std under another name.

`vstd`, the library that contracts and proofs are written with, is for `kernel` and the domains alone ([ADR 0091](adr/0091-prove-what-tests-cannot-cover-with-verus.md)).

`cargo test` runs the check through `xtask/tests/architecture.rs`; `cargo xtask architecture` runs it alone. CI's Code patterns job runs the ast-grep rule, as `ast-grep scan` does. Rules live in code, not just in this document, so they cannot drift apart unnoticed.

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

### Swapping an adapter

Adapters of a port are interchangeable because each passes the same contract: one suite of checks, in `infrastructure/tests/contract.rs`, that `kernel::contract_tests!` runs against every adapter. Where file contents are kept is the clearest example:

| `FILES_STORAGE` | Adapter | Contents are kept |
| --- | --- | --- |
| `local` (default) | `LocalBlobStore` | as files in `FILES_LOCAL_DIR` |
| `s3` | `S3BlobStore` | as objects in `FILES_S3_BUCKET`, on AWS or any service with the S3 API (`FILES_S3_ENDPOINT`) |
| (tests, `Modules::in_memory`) | `InMemoryBlobStore` | in memory |

The use cases take an `Arc<dyn BlobStore>`, and `server/src/main.rs` builds one from the configuration. Moving from a directory to S3 is a configuration change. Existing contents are not moved for you: a key is the file's name in the directory and the object's name after the prefix in the bucket, so keep the same keys when copying. Pause file mutations on all instances and let in-flight mutations finish. Complete the copy (`aws s3 sync data/files s3://<bucket>/<prefix> --exclude '.*'`), switch all instances to the new store, and only then resume mutations. A download whose content is missing from the active store returns 500, and the log names the missing content. Another store, such as Azure Blob Storage, is one adapter and one more line in the contract's `contract_tests!`; when it passes, it can replace the others ([ADR 0011](adr/0011-file-storage.md)).

Where jobs wait is chosen the same way:

| `JOBS_QUEUE` | Adapter | Jobs wait |
| --- | --- | --- |
| `postgres` (default) | `PgJobQueue` | in the jobs module's database |
| `sqs` | `SqsJobQueue` | as messages in the SQS standard queue `JOBS_SQS_QUEUE_URL`, on AWS or any service with its API (`AWS_ENDPOINT_URL_SQS`) |
| `rabbitmq` | `RabbitJobQueue` | as messages in the quorum queue `JOBS_RABBITMQ_QUEUE`, on the RabbitMQ 4.4 or later at `JOBS_RABBITMQ_URL` |
| (tests, `Modules::in_memory`) | `InMemoryJobQueue` | in memory |

Jobs queued in one are not moved to another: after switching, a worker on the old queue runs until it is empty ([guide](guides/run-work-in-the-background.md#switching-queues)). Dead jobs, and the keys that jobs are unique by, stay in Postgres whatever the queue ([guide](guides/run-work-in-the-background.md#choosing-the-queue)).

Who keeps the accounts is chosen the same way. With `AUTH_PROVIDER=oidc`, identity's `ExternalTokens` port is answered by `OidcTokens`, for whichever provider `AUTH_OIDC_ISSUER` names: moving from Firebase to Cognito, or from Auth0 to Entra ID, changes the configuration and no code. Users who already exist must be linked to their new identities before the switch, or their first call is refused with `users.email_taken` ([guide](guides/use-an-identity-provider.md#bring-existing-users-along)).

So is how email leaves. notifications' `EmailSender` port is answered by `SmtpEmailSender` for `MAIL_TRANSPORT=smtp`, by `SesEmailSender` for Amazon SES's API (`ses`), by `ApiEmailSender` for another provider's API (`mailgun`, `mailchimp`, `sendgrid`, `postmark`, `resend`) and by `LogEmailSender` for `log`; in a process that sends none, such as `grant-role`, by `RefusingEmailSender`, whatever the transport ([ADR 0101](adr/0101-make-the-email-sender-only-where-email-is-sent.md)). `server/src/main.rs` builds the one the configuration names, so moving from Mailgun to Postmark, or from an API to an SMTP relay, changes nothing else ([guide](guides/send-email.md)).

## Talking to another module

Modules never depend on each other, not even in tests ([ADR 0014](adr/0014-independent-modules.md)), so each one builds, tests and can be removed or copied into another project on its own. When orders needs to know whether a customer exists:

```mermaid
flowchart LR
    subgraph orders["modules/orders"]
        oa["orders-application<br/>PlaceOrder"] --> od["orders-domain<br/>CustomerDirectory (port)"]
    end
    subgraph users["modules/users"]
        ua["users-application<br/>UserDirectoryService"] --> uc["users-contracts<br/>UserDirectory"]
    end
    subgraph server["server"]
        b["bridges::orders<br/>UsersCustomerDirectory"]
    end
    b --> od
    b --> uc
```

1. `orders-domain` states what it needs, in its own words: `CustomerDirectory::exists`.
2. `users-contracts` publishes what users offers: `UserDirectory` and `UserSummary`, plain data with no domain types. `users-application` implements it (`UserDirectoryService`).
3. `server/src/bridges/orders.rs` implements orders' port with users' contract (`UsersCustomerDirectory`), and `server/src/modules.rs` plugs it in.

Neither module knows the other. Users can change its internals freely, orders keeps its own vocabulary, and if users becomes a separate service, or a project keeps its users elsewhere, only the bridge changes. A bridge translates and delegates: it holds no rules and no wording. It is tested in the server, against the module it calls, in memory.

Every link between modules is a bridge:

| Module | Needs (its port) | From (the contract) | Bridge, in `server/src/bridges/` |
| --- | --- | --- | --- |
| orders | `CustomerDirectory` | `users_contracts::UserDirectory` | `orders::UsersCustomerDirectory` |
| access | `KnownPrincipals` | `users_contracts::UserDirectory`, `identity_contracts::ServiceAccountDirectory` | `access::UsersAndServiceAccounts` |
| identity | `UserAccounts` | `users_contracts::{UserDirectory, UserRegistry}` | `identity::UsersAccounts` |
| identity | `EmailOutbox` | `notifications_contracts::Notifier` | `identity::NotificationsEmailOutbox` |
| identity | `PrincipalGrants` | `access_contracts::AccessGrants` | `identity::AccessPrincipalGrants` |
| users | `UserSessions` | `identity_contracts::TokenRevocation` | `users::IdentityUserSessions` |

Identity writes its own emails: `EmailIdentityMailer`, in its infrastructure, puts the words and links together and posts the result to identity's `EmailOutbox`, which the bridge hands to the notifications module. A new email changes identity only.

What every module needs is a port in the shared kernel instead, implemented by one module, which `server` hands to all of them: `kernel::Authorizer`, implemented by the access module (`PolicyAuthorizer`), and `kernel::FeatureFlags`, by the features module (`RolloutFlags`). In return, each module declares what can be asked of it (`MODULE_ACCESS`) and what it is releasing (`FEATURES`), which `server::modules::catalog()` and `feature_catalog()` collect. No module depends on `access` or `features`. The other way round, each module that keeps users' data implements `kernel::UserEraser`, and `server` hands them all to the users module, which runs them when a user is deleted ([Erasing a user](#erasing-a-user)). So does each module that records changes, with `kernel::ChangeRecords`, which `server` hands to the audit module for its one list ([ADR 0047](adr/0047-one-list-of-every-modules-changes.md)).

Calls between modules carry no actor: the calling module has already decided that its caller may do what it is doing. They are synchronous, and there is no transaction across modules, so a use case that writes to two modules must survive a failure between the two writes (sign-up does; see [ADR 0008](adr/0008-identity-module.md)). Asynchronous integration events between modules are not included yet.

## Security

Authentication (who is calling) happens once per request, at the edge. Authorization (what they may do) happens in the use cases, where the data is, by evaluating the policies that apply to the caller: those of its roles, of its groups, and its own ([ADR 0009](adr/0009-access-module.md), [ADR 0024](adr/0024-groups-and-policies-on-users.md)).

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
    U->>Z: authorize_or_hide(actor, orders:GetOrder on urn:bento::orders:order/{id}, orders:CustomerId = ...)
    Z-->>U: allowed, or 401, 403 or the order's 404
    U-->>H: OrderView, or the error
```

### Who is calling

- **Signing in** returns an access token and a refresh token. The access token is a JWT (HS256) that lives 15 minutes and carries the user's id and its session's, so checking it needs no database query: its signature, its expiry, and one round trip to Redis that asks whether its session has ended, which refuses it at once ([ADR 0026](adr/0026-revoke-access-tokens.md)). Its `kid` names the secret that signed it, `AUTH_JWT_SECRET` or one that it replaced and `AUTH_JWT_PREVIOUS_SECRETS` lists, so the secret can change without signing anyone out ([ADR 0085](adr/0085-rotate-the-jwt-secret-without-signing-anyone-out.md)). The refresh token is a random secret, stored only as a SHA-256 hash, that buys a new pair once: using it again revokes the whole session ([ADR 0008](adr/0008-identity-module.md)), until the token is deleted, `AUTH_TOKEN_RETENTION_DAYS` after it expired ([Data](#data)). Signing out ends the session of the refresh token that the client sends. Signing out of every other session keeps that one and ends the rest of the user's ([ADR 0131](adr/0131-sign-out-of-every-other-session-with-the-refresh-token-of-the-one-to-keep.md)).
- **Or an identity provider keeps the accounts** (`AUTH_PROVIDER=oidc`): clients sign in with Firebase, Auth0, Cognito, Entra ID, Okta, Keycloak or another OpenID Connect provider, and send its token. Identity checks the token against the provider's published keys, which it caches, and finds the user linked to the token's issuer and subject, creating the user on their first call. Users are never linked by email address. The account flows answer 404 `identity.provider_managed` ([ADR 0015](adr/0015-identity-providers.md), [guide](guides/use-an-identity-provider.md)).
- **Single sign-on (SSO) is the provider's too.** People sign in there, such as with Google or through their company's own SAML or OpenID Connect provider, and the identity module checks the provider's token, however they signed in. When a company removes someone, the API does not hear of it ([guide](guides/use-an-identity-provider.md#single-sign-on-sso)).
- **Programs sign in as service accounts**, with OAuth 2.0's client credentials grant ([ADR 0025](adr/0025-service-accounts.md), [guide](guides/call-the-api-from-another-service.md)).
  - At `POST /api/v1/auth/token`, a service account trades its id and a client secret for an access token of the usual kind, whose `sub` and `client_id` name it. There is no refresh token.
  - Secrets are 256 random bits, stored as SHA-256 hashes, and expire, after 90 days by default.
  - At most two secrets work at once, so a program can rotate its own: make the next one, switch to it, revoke the old one.
  - Revoking a secret stops the access tokens it bought at once, and deleting a service account stops all of its own.
  - Behind an identity provider there are no service accounts.
- **Attempts are limited** ([ADR 0038](adr/0038-limit-attempts.md)). Signing in, signing up, asking for a password reset or a new verification link, and asking for a token count against the caller's address (an IPv4 address, or an IPv6 /64), and signing in, the reset and the link also against the account: the email, whether or not an account has it, or the signed-in user. Past a limit, within a window that starts with the first attempt, the use case refuses before it hashes, checks or sends anything. REST answers HTTP 429 `identity.too_many_attempts` with `Retry-After`. GraphQL answers HTTP 200, as for every error, with an error whose `extensions.code` is `TOO_MANY_REQUESTS` and whose `extensions.retryAfter` is the seconds to wait. The token endpoint answers HTTP 429 with `Retry-After`, in OAuth's form: `temporarily_unavailable`. Refreshing, signing out, of one session or of every other, verifying an address and completing a reset are not limited: each takes a token that cannot be guessed. The limits are `AUTH_LIMIT_*` settings ([configuration](#configuration)), on by default. The counts live on the identity module's cache server, beside the list of revoked tokens but over a connection of their own, or in memory without one, under keyed hashes, never the address or the email. When they cannot be counted, the flows fail with 500 rather than go unlimited; the token endpoint's 500 is OAuth's `server_error`.
- **Requests are limited, once a project sets a limit** ([ADR 0084](adr/0084-limit-requests-to-every-route.md)). `APP_RATE_LIMIT_PER_PRINCIPAL` sets how many requests to every route, REST and `POST /graphql` alike, a signed-in user or service account may make in a window of `APP_RATE_LIMIT_WINDOW_SECS`, counted by its id, and `APP_RATE_LIMIT_PER_ADDRESS` how many anonymous callers may make from one address, as `APP_CLIENT_IP_HEADER` resolves it. Both are 0 by default, which limits nothing. A route may count apart, against limits of its own, declared in code beside the routes (`route_limits()` in `server/src/app.rs`): tighter, looser or none; a test fails on one that names no route. The health probes are never counted, nor an unknown path or a method that a route does not take; a request whose token is refused, or gives its caller no account, counts as an anonymous one. Past a limit, before the handler runs, REST answers HTTP 429 `request.too_many_requests` with `Retry-After`, `RateLimit-Policy` and `RateLimit`; `POST /graphql` answers HTTP 429 too, with a `TOO_MANY_REQUESTS` error that carries `retryAfter`; the token endpoint answers HTTP 429 in OAuth's form. A batch counts once. The counts live where the attempts' do, under keyed hashes of their own, never the id or the address, and a counted request fails with 500 while they cannot be counted. Signed-in and anonymous callers are counted apart, each kind over a connection to the cache server that nothing else uses, or in a store of at most 200,000 counts in memory, so a flood of anonymous requests holds up neither the signed-in callers' counts nor the list of revoked tokens, which each of their requests asks first. Once the cache server has refused a caller, each instance refuses it from memory until its window ends, so what one caller sends past its limit costs that server next to nothing. Behind an identity provider, instances share no secret to count under, so each counts in its own memory, whatever cache server is set.
- **Password hashes take turns.** Each hash or check of a password takes 19 MiB and tens of milliseconds of a core, so an instance runs at most four at once, fewer on fewer cores (`MAX_HASHES_AT_ONCE` in `modules/identity/infrastructure/src/passwords.rs`). The others wait their turn, until their request times out (`APP_REQUEST_TIMEOUT_SECS`). A reset link works once, and is spent in the token store that every instance shares before the password is hashed, so a request that brings it while another holds it, or after one has, hashes nothing and is refused with `identity.invalid_link`: one link starts at most one hash, in any instance, and a request that drops its connection cannot free the link for another.
- **A sign-in may hash its password again.** Each hash keeps the settings that it was made with, so a change of `Argon2PasswordHasher`'s settings breaks no password. At a user's next sign-in, once their password has matched, a hash made with other settings, higher or lower, is replaced by one made with the current ones, and no session ends. It is replaced only while it is still the one stored, so this undoes no password reset, no other sign-in and no erasure of the user that ran meanwhile. That costs a user's first sign-in after a change one more hash, but no wait for others: while every turn to hash is taken, or something else is changing the user's password, the sign-in leaves the old hash to a later one. When the new hash cannot be stored, or not within a second, the sign-in succeeds all the same. While instances with both settings run, as during a deployment, each may replace what the other made, which a sign-in after it settles. The old hash stays for a user who does not sign in, and for a password that the current rules would refuse, such as one set while shorter ones were allowed, until a reset replaces it.
- **The caller** is a `kernel::Actor`: anonymous, a user, a service account, or the system, which is for the command line and background jobs and is never built from a request. It also carries the caller's address, from the TCP connection or, behind a proxy, from `APP_CLIENT_IP_HEADER`. `server/src/auth.rs` resolves it and stores it in the request. Handlers take it with `web::CurrentActor`, resolvers with `web::graphql_actor(ctx)`, and pass it to the use case. What belongs to a person, such as placing an order for yourself, takes `actor.require_user()`, which refuses a service account with 403 `authorization.denied`. A missing, invalid or expired token makes the caller anonymous instead of failing the request, so that signing in and refreshing keep working when a client sends a stale token; a 401 then carries `WWW-Authenticate: Bearer error="invalid_token"`, unless the route asks for other credentials, as the token endpoint asks for HTTP Basic. A good token that cannot be given a user, such as a provider's without an email address, ends the request with the reason (`identity.email_required`, 403).

### What they may do

- **Use cases decide.** Every use case that reads or changes data takes `&Actor` first and asks its `kernel::Authorizer` before it returns or changes anything. Only checking a [feature](#feature-flags) may come first, and loading the resource when policies test its facts. Identity's flows that prove who the caller is ask no authorizer ([ADR 0033](adr/0033-who-authorizes.md)). Of them, signing up, signing in, asking for a reset and asking for a token take the actor for its address alone, to limit how often they are tried ([ADR 0038](adr/0038-limit-attempts.md)); refreshing, signing out, of one session or of every other, verifying an address and completing a reset take no actor. Resending a verification link asks no authorizer either: it takes the actor for the signed-in user, whose own address it acts on, and counts against that user as well as the caller's address. Use cases that only a bridge or the system calls take no actor. `cargo xtask architecture` refuses a use case that takes the actor and never asks, itself or through a function of its crate that it calls, unless an `// authorization: <reason>` comment above it names its exception, as each of those flows has, and so do the implementations of `Authorizer` and `FeatureFlags` ([ADR 0080](adr/0080-check-that-use-cases-authorize.md)). What each asks for, a test holds: `server/tests/api/refusals.rs` lists it for every REST route and GraphQL field, and sends each as callers whom no policy allows it ([testing](testing.md#levels)). The authorizer is asked so:
  - `authorizer.authorize(actor, &LIST_USERS.on(ALL_USERS))` gives a 401 (`authentication.required`) to anonymous callers and a 403 (`authorization.denied`) to users who may not;
  - `authorizer.authorize_or_hide(actor, &request, UserError::NotFound.into())` for data that belongs to someone: a caller who may not see it gets the resource's own 404, so that nobody can tell another person's data from missing data;
  - `authorizer.authorize_or_hide_unless_readable(actor, &request, read, hidden)` for changing someone's data: a caller who may read it but not change it gets a 403, and anyone else its 404;
  - a request carries the facts that policies test: `on_order(GET_ORDER, &order)` adds the order's customer, status and total;
  - `authorizer.authorize_each(actor, &requests)` for a list, once it has read its page: the orders, files and dead-jobs lists ask first with the facts they filter by, the customer, owner or kind, then about each item on the page, for the list's action and the item's read action, with the item's facts, and one refusal refuses the page ([ADR 0071](adr/0071-ask-about-each-item-a-list-returns.md)). The users, policies and service-accounts lists ask the same way, about each item without facts, since a read of one asks with none ([ADR 0077](adr/0077-ask-about-each-user-policy-and-service-account-a-list-returns.md)). So a policy that hides an item from a read hides it from the lists, and a list needs the read action too: `users:GetUser`, `access:GetPolicy` or `identity:GetServiceAccount`, and for files, `files:GetFile`, which also downloads their content. These asks name the list's resource, `urn:bento::orders:order/*` with `on_listed_order(GET_ORDER, &order)`, so the 403 names no item, and a policy that names one item's URN does not reach the lists. The first ask lacks the item's other facts: an `Allow` of a list action that tests one, such as `orders:Status`, needs `…IfExists`. `PolicyAuthorizer` reads the caller's policies once for all the requests.
- **Policies** are JSON documents in the grammar of AWS IAM: who may do what to which resources, under which conditions. A policy applies to the roles, groups, users and service accounts it is attached to. Everything is denied unless a statement allows it, and a statement that denies it wins over any that allows it. Every signed-in user holds this one, through `authenticated`:

```json
{
  "Version": "2012-10-17",
  "Statement": [{
    "Sid": "YourOwnOrders",
    "Effect": "Allow",
    "Action": ["orders:PlaceOrder", "orders:GetOrder", "orders:ListOrders", "orders:CancelOrder"],
    "Resource": "urn:bento::orders:order/*",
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
| `Resource` / `NotResource` | `*` or a URN, `urn:<app>:<tenant>:<module>:<type>/<id>`, one or an array; `*` and `?` are wildcards in any part, and variables such as `${principal:Id}`; case-sensitive |
| `Condition` | `{ "<operator>": { "<key>": value or values } }`, optional; every operator and key must hold |

Operators: `StringEquals`, `StringNotEquals`, `StringEqualsIgnoreCase`, `StringNotEqualsIgnoreCase`, `StringLike`, `StringNotLike`; `NumericEquals`, `NumericNotEquals`, `NumericLessThan`, `NumericLessThanEquals`, `NumericGreaterThan`, `NumericGreaterThanEquals`; the same six for `Date`; `Bool`; `IpAddress` and `NotIpAddress` (addresses or CIDR ranges); `Null`. A `ForAnyValue:` or `ForAllValues:` prefix tests keys with several values, and an `IfExists` suffix makes the condition hold when the request lacks the key. `Principal` is refused, and so are `${…}` variables in actions.

| Condition key | Value |
| --- | --- |
| `principal:Id` | the caller's id: a user's or a service account's; absent for anonymous callers |
| `principal:Role` | every role the caller holds, implicit ones and its groups' included |
| `principal:Group` | every group the caller is in; absent when it is in none |
| `request:CurrentTime` | the time of the request |
| `request:SourceIp` | the caller's address, when it is known |
| `orders:CustomerId` | the customer whose order it is, whose orders are listed, or who places one |
| `orders:Status` | `PLACED` or `CANCELLED` |
| `orders:TotalCents` | the order's total, in cents |
| `access:PolicyName` | the policy being attached to or detached from a role, a group, a user or a service account |
| `access:GroupName` | the group being given a role or losing one, with `access:AssignGroupRole` and `access:RevokeGroupRole` |
| `files:OwnerId` | the owner of the file, whose files are listed, or who uploads one |
| `files:ContentType` | the file's media type without parameters, lowercased: `image/png` |
| `files:Size` | the size of the file's content, in bytes |
| `jobs:Kind` | the kind of a dead job, such as `files:DeleteContent`, or of those listed |

The first five are global: the authorizer sets them, and a use case cannot forge them.

| Module | Actions | Resources |
| --- | --- | --- |
| `users` | `GetUser`, `ListUsers`, `DeleteUser` | `urn:bento::users:user/<id>` |
| `orders` | `PlaceOrder`, `GetOrder`, `ListOrders`, `CancelOrder` | `urn:bento::orders:order/<id>` |
| `files` | `UploadFile`, `GetFile` (the record and the content), `ListFiles`, `DeleteFile` | `urn:bento::files:file/<id>` |
| `features` | `ListFeatures`, `UpdateFeature`, `ListEnabledFeatures` | `urn:bento::features:feature/<name>` |
| `jobs` | `ListDeadJobs`, `GetDeadJob`, `RetryDeadJob`, `DeleteDeadJob` | `urn:bento::jobs:dead-job/<id>` |
| `audit` | `ListChanges` | `urn:bento::audit:change/*` |
| `identity` | `ListServiceAccounts`, `CreateServiceAccount`, `GetServiceAccount`, `DeleteServiceAccount`, `ListClientSecrets`, `CreateClientSecret`, `RevokeClientSecret` | `urn:bento::identity:service-account/<id>` |
| `access` | `ListPolicies`, `GetPolicy`, `PutPolicy`, `DeletePolicy`, `ListRoles`, `PutRole`, `DeleteRole`, `AttachRolePolicy`, `DetachRolePolicy`, `AssignRole`, `RevokeRole`, `ListUserRoles`, `AssignGroupRole`, `RevokeGroupRole`, `ListGroups`, `PutGroup`, `DeleteGroup`, `ListGroupMembers`, `AddGroupMember`, `RemoveGroupMember`, `AttachGroupPolicy`, `DetachGroupPolicy`, `ListUserGroups`, `ListUserPolicies`, `AttachUserPolicy`, `DetachUserPolicy` | `urn:bento::access:policy/<name>`, `urn:bento::access:role/<name>`, `urn:bento::access:group/<name>`; the `User` actions act on `urn:bento::users:user/<id>`, or on `urn:bento::identity:service-account/<id>` for a service account |

- **Resources are named by URNs**: `urn:<app>:<tenant>:<module>:<type>/<id>`, such as `urn:bento::orders:order/0193…` ([ADR 0029](adr/0029-urn-resource-names.md)). `<app>` is the project's name (`kernel::APP`, which `cargo xtask rename` sets), and `<tenant>` is empty: no resource belongs to a tenant yet. Each module's `authorization.rs` builds its names with `kernel::urn` (`order(id)`, `ALL_ORDERS`). In a policy, `*` and `?` may stand in any part, and a `*` may run across parts: `urn:bento::orders:*` is every resource of orders, and `urn:bento::*` everything. A pattern is checked part by part when it is written, wildcards included, up to its first `*`.
- **Modules declare what they can be asked.** Each module lists its actions, resource types and condition keys, and the policies it ships, in `domain/src/authorization.rs` (`MODULE_ACCESS`), with the policy documents in `domain/policies/`. A policy is checked against these lists when it is written: an unknown action, module, resource type or condition key, or a resource of another application or of a tenant, is a 422 (`access.invalid_policy`) that names the statement.
- **Roles** are held by users, service accounts and groups. Every signed-in user also holds `authenticated`, every service account `service`, and every caller without a token `anonymous`; nobody, and no group, can be given or lose these three. They do not overlap: a signed-in caller holds `authenticated` and not `anonymous`, and a caller whose token is refused is anonymous. So a policy on `anonymous` alone opens a route to callers without a token, and to those with a stale one, but not to signed-in users: to open it to everyone, attach the policy to `anonymous`, `authenticated` and `service`.
- **Groups** hold users and service accounts. A member holds the group's roles, and the group's policies apply to it. Groups do not nest, and none ships with the code. Giving a role to a group takes `access:AssignGroupRole` on the role, not the `access:AssignRole` that gives it to a user, since the group's members, later ones included, all hold it: a policy that lets someone give a role to users does not reach groups. Adding a member gives them everything the group holds.
- **A policy attached to a user or a service account** applies to it alone. Roles and groups name what people and programs do, and suit most grants; a policy on one of them suits an exception.

| Role | Held by | Policies |
| --- | --- | --- |
| `admin` | users given it | `AdministratorAccess` (everything) |
| `support` | users given it | `UsersReadOnlyAccess`, `OrdersReadOnlyAccess`, `FeaturesReadOnlyAccess` |
| `authenticated` | every signed-in user | `AccessSelfService`, `UsersSelfService`, `OrdersSelfService`, `FilesSelfService`, `FeaturesSelfService` |
| `service` | every service account | `IdentitySelfService`, `FeaturesSelfService` |
| `anonymous` | every caller without a token | `FeaturesSelfService` |

| Built-in policy | Allows |
| --- | --- |
| `AdministratorAccess` | everything |
| `AccessReadOnlyAccess` | reading policies, roles and groups, and who holds them (attached to no role) |
| `AccessSelfService` | reading your own roles, groups and policies |
| `IdentitySelfService` | for a service account: reading itself, and listing, creating and revoking its own client secrets |
| `IdentityReadOnlyAccess` | seeing every service account, and when its secrets expire and were last used, never the secrets (attached to no role) |
| `UsersSelfService` | reading yourself |
| `UsersReadOnlyAccess` | reading and listing any user |
| `OrdersSelfService` | placing, reading, listing and cancelling your own orders |
| `OrdersReadOnlyAccess` | reading and listing any order |
| `OrdersFullAccess` | everything with any order (attached to no role) |
| `FilesSelfService` | uploading, reading, listing and deleting your own files |
| `FilesReadOnlyAccess` | reading and listing anyone's files (attached to no role: files can be private documents) |
| `FeaturesSelfService` | asking which features are on for you |
| `FeaturesReadOnlyAccess` | seeing every feature and who it is on for |
| `FeaturesFullAccess` | setting who any feature is on for (attached to no role) |
| `JobsReadOnlyAccess` | seeing the jobs that died, their payloads and why (attached to no role: payloads can name people) |
| `JobsFullAccess` | seeing, retrying and deleting the jobs that died (attached to no role) |

- **Built-ins come from the code.** At startup, `InstallBuiltIns` creates the built-in roles and policies that are new, and updates those the code changed. Servers may start at the same moment: one that finds that another wrote a built-in first reads it again, and goes on, and it warns of a role that it created without one of its policies, which a server of an older release then created ([ADR 0122](adr/0122-read-a-built-in-again-when-another-server-wrote-it-first.md)). It detaches a policy that the code retires, by listing it in `RETIRED_BUILT_IN_POLICIES` (`server/src/modules.rs`), from every role, group, user and service account, and deletes it; a built-in that this build neither ships nor retires, which a newer build made, it leaves as it is, with a WARN ([ADR 0032](adr/0032-retire-built-ins-by-name.md)). Each built-in records the revision of the built-ins that last wrote it, `BUILT_INS_REVISION` in `server/src/modules.rs`, which the pull request that changes a built-in raises, and a test checks against `server/built-ins.json`. A build leaves what a later revision wrote as it is, with a WARN: an older release, during a rollout or after a rollback, neither overwrites stored newer versions nor stops at a role that a newer one retired. If the newer release deleted a retired policy, the older release recreates it on startup and restores its permissions on its default roles until a newer instance retires it again ([ADR 0040](adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)). It also warns about stored policies that the catalog no longer accepts, such as one that names an action a release renamed. The API cannot change or delete them. Admins create their own roles, groups and policies, and attach any policy to any role, group, user or service account, through `/api/v1/policies`, `/api/v1/roles`, `/api/v1/groups`, `/api/v1/users/{id}/policies` and `/api/v1/service-accounts/{id}/policies`, or GraphQL.
- **Changes apply at once.** The authorizer reads the caller's groups, roles and policies on each request. So giving or taking a role, adding or removing a member, or changing a policy applies from the caller's next request, a service account's too.
- **Changes are recorded** ([ADR 0041](adr/0041-record-changes-to-who-may-do-what.md)). Every write to a policy, role or group, and to what a user or service account holds, and creating and deleting a service account and creating and revoking a client secret, saves a record in its own module's schema (`access.changes`, `identity.changes`), in the same transaction: who acted (`actor.principal_id()`, or the system for the built-ins, the `bento` commands and a deleted user's erasure), the action, the resource's URN and the other resource or principal it concerned, and when. A write that changes nothing records nothing. The repositories' write methods take the record (`kernel::Change`), so a write cannot leave it out, all but the retention sweep's: deleting client secrets that stopped working changes nothing about who may do what, and records nothing ([ADR 0039](adr/0039-delete-rows-past-their-retention-period.md)). Each record is logged too, as a `change recorded` event with ids and URNs only. Records are never changed or deleted: no port has a method for it, and a trigger on each table, enabled `ALWAYS`, refuses every `UPDATE`, `DELETE` and `TRUNCATE`, so that only DDL, by the tables' owner, or a superuser could ([ADR 0046](adr/0046-refuse-edits-to-records-of-changes.md)). Admins read them, newest first, at `GET /api/v1/access/changes` and `GET /api/v1/identity/changes`, or `accessChanges` and `identityChanges`: `access:ListChanges` and `identity:ListChanges`, which only `AdministratorAccess` allows out of the box. Setting a feature's rollout, deleting a user, and retrying or deleting a dead job are recorded too, in `features.changes`, `users.changes` and `jobs.changes`, the same way ([ADR 0049](adr/0049-record-every-admin-action.md)). So are cancelling another user's order, in `orders.changes`, and deleting another user's file, in `files.changes`, whoever a policy lets do it, with the order's customer or the file's owner as the principal; a customer's cancel of their own order, an owner's deletion of their own file, and an erasure's, are not recorded ([ADR 0054](adr/0054-record-what-someone-does-to-another-users-data.md)). Admins read every module's records in one list, at `GET /api/v1/audit/changes` or `auditChanges` (`audit:ListChanges`, and what each module's own list asks, so that a deny of a module's list holds there too), which the audit module merges from each module's `kernel::ChangeRecords` ([ADR 0047](adr/0047-one-list-of-every-modules-changes.md)). A module with no list of its own, such as features, users, jobs, orders or files, is read only there.
- **Whoever may write a policy decides what its roles, groups, users and service accounts allow.** A role, group, user or service account follows the current document of each policy attached to it, as in AWS IAM, and `PutPolicy` checks who may write the policy's name, not what its new statements grant. Give `access:PutPolicy` on a policy that is attached to a role, group, user or service account only to someone you would let attach any policy to it.
- **The first admin** is made from the command line: `bento grant-role <user-id> admin` (`cargo run -p server -- grant-role …` in development). Whoever gives a role, by this command or through the API, names the user by the id that the person read with their own token, from `GET /api/v1/users/me`. An address does not say whose account it is, since anyone can sign up with one before its owner does, and the command refuses one ([ADR 0100](adr/0100-give-a-role-by-the-users-id-never-by-an-address.md)). If admins lock themselves out, `bento attach-policy admin AdministratorAccess` or `bento detach-policy admin <policy>` is the way back.

## Feature flags

A feature is behaviour that is merged but released only to the callers an admin chooses. Every feature is off until an admin turns it on ([ADR 0013](adr/0013-feature-flags.md)).

- **Modules declare their features** in `domain/src/features.rs`. A `kernel::Feature` has a name, `<module>:<PascalCase>` like `orders:Reorder`, and a description of what turning it on changes. `server`'s `feature_catalog()` collects every module's `FEATURES`, and the server does not start if two share a name or one is malformed.
- **Use cases ask** `kernel::FeatureFlags`, which `server` gives to each module that has features: `features.require(actor, REORDER)` first, or `features.is_on(actor, REORDER)` to change only part of what a use case does. Modules depend on the kernel's port, never on the features module.
- **A feature that is off does not exist** for that caller. A use case behind it answers `feature.unavailable` (404) before it authorizes, so the caller learns nothing about the use case or about the data it would touch.
- **Off is the answer whenever there is doubt.** A feature is off when its rollout was never set, when no module declares it, and when its rollout cannot be read; that error is logged, and the request goes on without the feature. Nothing in code turns a feature on.
- **Flags are not permissions.** A policy says who may do something; a feature says whether it is released. A use case behind a feature still authorizes.
- **Features are temporary.** Once a feature is on for everyone and has proved itself, delete it and its checks. The metric `features.checks` says how often each is asked for, and how often it is on ([Telemetry](#telemetry)). Never declare its name again: its stored rollout would come back with it.

### Rollouts

A rollout says who a feature is on for: any caller that one of its parts includes.

| Part | On for |
| --- | --- |
| `everyone` | every caller, signed in or not |
| `percent` | that share of signed-in users, from 0 to 100 |
| `users` | these signed-in users, at most 1000 |

- **A user's place in the percentage is fixed:** the first 8 bytes of the SHA-256 of `<feature>/<user id>`, as a number, modulo 100. Raising the share only adds users, and each feature picks its own share of them. Callers who are not signed in, service accounts and the system are in only through `everyone`.
- **Admins set rollouts at run time**, with `PUT /api/v1/features/{name}` or the `updateFeature` mutation (`features:UpdateFeature`). A rollout replaces the one before, and `{}` turns the feature off. Checks read `features.rollouts` from the writer, so a change applies from the next request. Each rollout records when it was set and by whom, and each change is logged.
- **An operator or a script sets one from a shell**, with no token, and with no instance that serves: `bento set-rollout orders:Reorder '{"percent": 10}'` takes the same JSON, calls the same use case as the system, and prints the feature as the API answers it ([ADR 0128](adr/0128-set-a-rollout-from-the-command-line-never-from-configuration.md)). No setting turns a feature on or off.
- **A change can be refused once the rollout it was decided on has changed** ([ADR 0083](adr/0083-refuse-a-rollout-change-made-from-a-stale-read.md)). Each answer about a feature gives its rollout's `version`, the time it was set, to the microsecond, as opaque text. A change that sends it back as `expectedVersion` is saved only while the rollout is still at that version: once another admin, or the erasure of a deleted user, has set it since, it answers 409 `features.changed_concurrently` and changes nothing, so that it undoes neither. The client reads the feature again and decides again. A change without `expectedVersion` replaces whatever is set.
- **Clients ask what is on for them**, with `GET /api/v1/features/enabled` or `enabledFeatures`, to show or hide what the server would refuse anyway. Every caller may ask (`FeaturesSelfService`, attached to `authenticated`, `service` and `anonymous`). When the rollouts cannot be read, this answers an error rather than an empty list, so that a client can keep what it had.

The port follows the model of [OpenFeature](https://openfeature.dev), the open standard for feature flags: a flag is evaluated for a caller, and any failure gives the default, which here is always off. A provider such as LaunchDarkly, Unleash or flagd can implement `kernel::FeatureFlags` in place of the features module, with no change to the use cases.

## Notifications

The notifications module offers `notifications_contracts::Notifier`, which other modules reach through a bridge (identity's `EmailOutbox`). Sending does not talk to a mail server: it adds a row to the module's outbox (`notifications.notifications`), and queues a [job](#background-jobs), `notifications:SendEmail`, that names the row and holds nothing else. A free worker runs it within about a second ([ADR 0103](adr/0103-send-email-through-jobs.md)):

- The job says when to try, the outbox whether there is still something to send. A job whose email was sent, given up on or erased sends nothing, so a job that runs twice does no harm, and neither does an admin's retry of a dead one.
- A failed delivery is retried as any job is: 15 seconds later, then twice as long after each failure, each wait cut by up to half, up to 8 attempts over 16 to 32 minutes. The outbox keeps those attempts apart whatever brings them: after a failure, the email is due again after the shortest of those waits, 7.5 seconds, then twice as long each time, and a job that comes earlier is put off until then. After the eighth, the email is marked failed. A refusal fails at once: an HTTP 4xx other than 401, 403, 408, 420, 425 and 429, an SMTP 5xx reply other than 523, 524, 525, 530, 534, 535 and 538, or a recipient that Mailchimp rejects. Either way the job dies, when it runs again if its worker stopped in between, and admins find it among the [dead jobs](#background-jobs), by its email's id. The reason is kept in the outbox alone, in `last_error`, since a mail server's reply often repeats the address.
- With an HTTP 401 or 403, or one of those seven SMTP replies, the provider refuses the sender, as when its key was revoked, and would refuse every email. So emails wait until someone has put that right ([ADR 0102](adr/0102-keep-emails-while-the-provider-refuses-the-sender.md)). For a minute after such a refusal, the process holds its other emails, and one error in the log says why. Unless the login itself was refused (401, 534, 535 or 538), the refusal may be about one recipient alone. So it then holds only those that have waited before, and none for 16 minutes after the provider took an email: a few refused addresses do not hold up everyone's. An email whose job comes is due again after as long as it has waited since it was queued, from 1 minute to 15, and neither it nor its job loses an attempt. Once it has waited for 24 hours, it is tried whatever others were told, and given up on, as after a refusal of the email, if the provider still refuses the sender.
- One worker at a time tries an email: it claims the row (`FOR UPDATE SKIP LOCKED`) for 5 minutes, 4 more than its try may take, since the outbox checks the claim by its database's clock too, and that may be ahead of the worker's. Where it is further ahead, nothing is sent, since an outcome could not be saved, and the jobs that fail and die of it say so. A job that finds its email claimed is put off until that lease ends, so an email held by a worker that crashed is retried then.
- Each send holds its email's row, and so a database connection, so that an erasure waits for it. A process sends at most a quarter as many emails at once as a pool has connections (`DATABASE_MAX_CONNECTIONS`), or as its worker runs jobs (`JOBS_CONCURRENCY`), whichever is fewer: 2 by default, and one at least. Any other email's job is put off at once, and those come back one after another, 50 a second for each email that may be sent at once. So emails take at most a quarter of the slots of a worker that has 4 or more, however slow the mail server is, and however many wait, the worker has time for other jobs.
- An email that has been due for 10 minutes gets another job: every minute, the `Sweeper` (`server/src/retention.rs`) looks for those whose job could not be queued, was lost, or died with the email still pending, as when the worker stops at each of its tries. The email must also have been due for as long as it had waited before, so that a queue that is only behind does not fill with jobs: the next jobs of one that is never tried come 20 minutes after it was queued, then 40, and so on, twice as long each time. If the queue does not take a job, or the process is told to stop, the sweep gives the email back, and the next one finds it, a minute later or on another instance.
- Whoever posts an email waits for the outbox alone. The job is queued apart from the request (`Jobs::enqueue_without_waiting`), so that a slow queue does not make a password reset take longer for an address that has an account. If queuing it fails, or takes over a minute, that is logged, and the email, which is in the outbox, gets its job as above.
- An attempt counts once it starts: the worker saves the count before the send, so an attempt whose outcome is never saved, as when the worker stops mid-send or the outbox cannot be written, counts too. An email claimed again after its eighth is marked failed unsent, with "out of tries" in `last_error`.
- An attempt that the outbox fails before the send is taken back, and its job is put off for as long as it has waited already, from 15 seconds to 5 minutes. An outbox that does not answer has failed after 8.5 seconds, long before the job's timeout. So an outage, for however long, costs the email one attempt at most, where it begins between the count and the send. It costs the job none, or one where the queue fails with the outbox, as when one database holds both: the job then runs again when its lease ends.
- Delivery is at least once: a crash between sending and recording, or an outbox that fails just then, can send an email twice. The log warns when it was the outbox.
- An email sent or given up on is deleted `MAIL_RETENTION_DAYS` later (30 by default), with its address ([Data](#data)). A pending one is kept however old.

Email goes out through SMTP (`MAIL_TRANSPORT=smtp`), which is Mailpit in development (`docker compose up -d`, inbox at <http://localhost:8025>). It can also go through a provider's HTTP API: Amazon SES's (`ses`), with the AWS SDK's credentials ([ADR 0048](adr/0048-amazon-ses-api.md)), or another's (`mailgun`, `mailchimp`, `sendgrid`, `postmark` or `resend`, with `MAIL_API_KEY`). Or it can be left unsent, with its recipient and subject in the log (`log`). Every transport sends the same emails and sorts failures by the same rule ([ADR 0016](adr/0016-email-providers.md), [guide](guides/send-email.md)). A notification has a channel (`Message::Email` today); SMS or push is a new channel, a sender port and an adapter ([ADR 0010](adr/0010-notifications-module.md)).

## Background jobs

Work that can wait, or that must outlast a failure of what it calls, is a job ([ADR 0019](adr/0019-background-jobs.md), [guide](guides/run-work-in-the-background.md)). A module declares each kind of job (`domain/src/jobs.rs`: `JobKind::new("files:DeleteContent")`), queues jobs from its use cases through `kernel::Jobs`, and runs them with a `kernel::JobHandler` in its application layer. The jobs module implements the port, and keeps the jobs in its `JobQueue` until they are done: in Postgres (`jobs.jobs`), in SQS ([ADR 0020](adr/0020-jobs-on-sqs.md)) or in RabbitMQ ([ADR 0021](adr/0021-jobs-on-rabbitmq.md)).

- **Queuing takes 6 seconds at most** (`ENQUEUE_TIMEOUT`), or half of `APP_REQUEST_TIMEOUT_SECS` if that is less, and then fails, since a RabbitMQ broker short of memory or disk holds whoever publishes. It goes on for up to a minute all the same, so a job whose caller got an error may still run. A use case that can do without the job, and must not take longer for it, does not wait at all (`enqueue_without_waiting`) ([ADR 0103](adr/0103-send-email-through-jobs.md)).
- **A worker in each instance** claims due jobs and runs up to `JOBS_CONCURRENCY` of them at once, each in a task of its own, with its kind's timeout (60 seconds by default). Postgres hands each job to one claim (`FOR UPDATE SKIP LOCKED`), and so does RabbitMQ, which keeps it with the channel that took it. SQS hides a message it has handed out, but a standard queue may now and then hand one out twice at once, so handlers must allow one job to run twice at the same time. `bento serve` runs the worker beside the API, and `bento work` alone (`APP_RUN_WORKERS=false` keeps it out of `serve`).
- **A claim is a try, and a lease.** The job is due again when the lease runs out, so the job of a worker that stops runs again, and that try counts.
- **A kind the worker does not know is passed over.** A worker that claims a job of a kind its release does not declare, such as a newer release's job during a rollout, gives it back untried, for a worker that knows the kind: due again after as long as workers have passed it over, from 15 seconds to 5 minutes. Once they have passed it over for a day, as when no running release knows the kind, the next one keeps it as a dead job, "for 24 hours, workers that do not know the job kind … passed it over", for an admin to retry ([ADR 0040](adr/0040-leave-a-newer-releases-jobs-and-built-ins.md)).
- **At least once.** A job can run twice: when it is queued twice, or when a worker finishes after its lease ran out. Handlers are idempotent. A job's id is the same on every try, for use as an idempotency key. Order is best effort.
- **A job may be unique by a key** (`NewJob::unique_by`): while a job of its kind with that key waits or runs, queuing another queues nothing and returns the id of the first, once that one is queued. Whatever the queue, the jobs module keeps each key's SHA-256 hash, never the key, in `jobs.unique_keys`, which one `INSERT … ON CONFLICT` writes, so two instances never both take it, and the job carries the hash through the queue. The key is released once the job succeeds, fails for good or dies, or when queuing it fails; queuing it goes on when its request ends. The key expires an hour after the job is next due (`KEY_HOLD`), or after a minute if the job was never queued (`QUEUING_HOLD`), which bounds a key that nothing releases ([ADR 0086](adr/0086-let-a-job-be-unique-by-a-key.md)).
- **The error decides.** An `Internal` error (an outage, a timeout, a panic) is tried again: 15 seconds later, then twice as long after each failure, up to an hour, each wait cut by up to half (jitter), up to the kind's number of tries (10 by default). An error that says when to try again (`AppError::too_many_requests`), as when what the job calls asks its callers to wait, puts the job off until then, from a second to a day, and counts no try ([ADR 0103](adr/0103-send-email-through-jobs.md)). Any other error kills the job at once. A job that goes back to the queue holds its slot for a second at most while the queue takes it, though a RabbitMQ broker short of memory or disk takes none until it recovers.
- **Dead jobs are kept** in `jobs.dead_jobs` (the dead-letter queue), with their payload, tries and last error, until an admin retries or deletes them (`/api/v1/jobs/dead`), or an operator does from a shell ([`bento dead-jobs`](guides/run-work-in-the-background.md#when-a-job-dies)), or for `JOBS_DEAD_RETENTION_DAYS` (90 by default), after which they are deleted ([Data](#data)). A kind declared `never_swept()`, such as an erasure's, waits for an admin however long that takes. Retrying queues the same job, with all its tries ahead of it. Each retry and each deletion is recorded in `jobs.changes`: who did it, and when ([ADR 0049](adr/0049-record-every-admin-action.md)).
- **Each try is a trace of its own**, a consumer span `job <kind>` linked to the trace that queued the job, and its duration is recorded in `jobs.try.duration`.
- **Every process says how many jobs wait**, for how long the one due the longest has waited, where the queue can tell, and how many dead jobs are kept: gauges that it reads as its metrics go out, so a backlog shows while no worker runs. It says the same of the emails in the outbox, since most of those that wait have no job that is due ([ADR 0112](adr/0112-measure-the-backlogs-of-jobs-and-of-email.md)).

## Files

The files module keeps what users upload. A file is a record in Postgres (`files.files`: owner, name, media type, size and key) and its content, in a `BlobStore` under that key ([ADR 0011](adr/0011-file-storage.md)).

- **Content before record.** An upload stores the content, then the record. Deleting removes the record, then queues a job (`files:DeleteContent`) that removes the content, tried again while the store does not answer. A failure in between leaves content that no record points to, never a record without content. When the record is not saved, the upload removes the content, or queues `files:DeleteContent` for it when that fails too.
- **Uploads are REST only:** `POST /api/v1/files?name=<name>`, with the content as the body and its media type as `Content-Type`. The body is held in memory, up to `FILES_MAX_BYTES` (10 MiB by default); a larger one gets a 413 (`request.too_large`).
- **Policies can test what is uploaded.** `files:ContentType` is the media type without parameters, lowercased, so a `Deny` on `text/html` also stops `Text/HTML; charset=utf-8`. `files:Size` is the size in bytes, for limits per role.
- **Downloads cannot act as pages.** `GET /api/v1/files/{id}/content` answers with `Content-Disposition: attachment`, `X-Content-Type-Options: nosniff` and `Content-Security-Policy: sandbox`, so an uploaded HTML or SVG file is saved, not run. It also carries `Cache-Control: private, no-store`, so no shared cache keeps a copy.
- **Names** are what downloads are saved as: 1 to 255 characters, with no slashes, control characters or invisible text-direction controls, U+061C ARABIC LETTER MARK among them since #187 (an override, U+202E, between `invoice` and `fdp.exe` makes the name display as `invoiceexe.pdf`). Non-ASCII names reach the browser through `filename*` (RFC 8187).

## Erasing a user

An admin deletes a user with `DELETE /api/v1/users/{id}` or the `deleteUser` mutation (`users:DeleteUser`, which no built-in policy allows, so only `AdministratorAccess` does). The access tokens this server signed for them stop, on every instance that shares its cache server, and their account goes at once ([ADR 0074](adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)); a provider's tokens work until they expire, and a `users:EraseUserData` job erases what every module holds about them ([ADR 0042](adr/0042-erase-a-user-in-every-module.md)). The deletion is recorded with the account's, in `users.changes`: who deleted the user, and when ([ADR 0049](adr/0049-record-every-admin-action.md)).

- **Each module erases its own data**, through its `kernel::UserEraser`, which gets the user's id, their address and `until`, how late what it finds by the address alone counts as theirs, and nothing else. `server` lists the erasers in the order they run (`erasers` in `src/modules.rs`):

  | Module | Erases |
  | --- | --- |
  | `identity` | First, it refuses every access token issued to the user until then. Then it deletes their credential, sessions, email-link tokens and links to a provider |
  | `access` | Their roles, group memberships and attached policies |
  | `features` | Their id, from every rollout that names it |
  | `orders` | Their orders |
  | `files` | The records of their files created until `until`, 100 at a time and the rest by `files:EraseOwnerFilesUntil` jobs, which carry that time; their contents, by a `files:DeleteContent` job each |
  | `notifications` | Every email about their account, pending or sent, and those to their address that are about no account, until `until`; not those of a new account with the same address |

- **The job finishes the erasure, whatever fails.** It deletes the account if it is still there, and records that as the deletion of whoever asked for it ([ADR 0052](adr/0052-record-an-account-the-erasure-job-deletes-as-the-admins-deletion.md)), and asks every module, even after a step fails, the account's deletion included, then fails the try if any did. A pass of this release first reads the users module's record of the erasure (below): while it cannot, as while the users database does not answer, it asks no module, and fails the try, since it cannot tell whether its erasure has finished. One that an earlier release queued still has the other modules erase then, and fails the try: a first pass cannot note the erasure, and leaves the account, and a last pass reads no record. The next try takes every step again, and each eraser is idempotent. Each module has an equal share of half a try, 5 seconds with the template's six, and the account's deletion as long; a step that takes longer fails. The job is tried 20 times, over six to twelve hours, then waits as a dead job for an admin to retry.
- **It runs twice.** A request or a job that was running when the account went can still write for the user after the job's first pass: an order past its check of the customer, an upload, a refresh, a reset link, an email. A password reset that a pass overlaps saves no password, or one that the pass deletes: it saves it, under the user's lock, only while its link is still kept, in the transaction that ends the user's sessions, and a pass deletes the user's links before it deletes their password under that lock (#293). So the first pass queues the last, due a minute after the longest a request or a try of a job may run (`APP_REQUEST_TIMEOUT_SECS`, or the longest job timeout): two minutes with the defaults. It queues it once it has succeeded, and on its first try even when a module failed, once the account is gone, so that a last pass is set while one keeps failing, even if the first pass dies; a later try that fails queues one only while the record below names none. By then, whatever began while the user's tokens still worked has ended, and the last pass erases what it wrote. The request notes the erasure in a record of the users module, `users.erasures`, before it queues the first pass, which carries the erasure's id and erases only while the record names it: run again once the erasure has finished, it erases nothing. Each last pass carries an id, and the record names the one queued the latest: only that one erases, and one that it superseded, run late, erases nothing. The erasure ends when the latest last pass succeeds after a first pass that has, not when any last pass does, even one that has already stopped the user's tokens, and no pass of it erases after. Until then, no account is made under the user's id (409 `users.erasure_pending`), since a pass erases by it; nor after, for as long as a try of a pass that read the record before may still run, the longest a request or a try of a job may, and a minute, by the users database's clock. The record stays that long, ended, and the retention sweep deletes it ([ADR 0094](adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)). During a rollout, a pass that the earlier release queued carries no id, and erases as it did, whatever account has the id then, and so does a `files:EraseOwnerFiles` job, whose payload is the owner's id alone. A last pass that a worker of the earlier release queued as it failed the first try of a first pass of this release ends the erasure if it succeeds here before any try of that first pass here has found the account gone: the first pass's next try then erases nothing and queues no last pass, so what a request still running wrote after that pass ran stays ([ADR 0094](adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md#consequences)). It assumes that every instance has the same request timeout and shares the list of revoked tokens.
- **No eraser needs another module's data**, which may be gone already. The request that deletes the account stops the user's tokens just before, through a bridge to identity, after it has queued the job: if it cannot, it fails, and the job deletes the account. Identity's eraser goes first and stops them again, so that they stop before the rest is erased even where the request could not. If the list cannot answer it either, or refuses its script, identity's eraser still deletes the user's sessions, email links, password and provider links, the other erasers run all the same, and the try fails: requests with the user's tokens fail with 500 while the list cannot be read, and a later try stops the tokens, which until then, or until they expire, work wherever it can be read. Each time, they stay refused for an hour and a minute plus twice `APP_REQUEST_TIMEOUT_SECS`, until even one that a refresh under way issued has expired, and once every instance runs this release, listing the user again never shortens that: during the rollout, an instance of the earlier release writes its own, shorter, entry over a longer one ([ADR 0074](adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)).
- **No claimed email is sent once erased.** A worker takes the row's lock of each email it claimed right before it sends it, checks that the email is still there, and keeps the lock until the send has ended: an erasure that comes meanwhile waits for the send.
- **Users may not delete themselves** by default: a stolen token could then erase an account for good. A policy on `authenticated` that allows `users:DeleteUser` on `urn:bento::users:user/${principal:Id}` lets them.
- **Behind an identity provider**, delete the user at the provider first, and here once their last token has expired: a token that is still good gets 409 `users.erasure_pending` until the erasure has ended and the time above has passed, and then makes the account again, with the same id, empty, which no pass of that erasure, nor a files job that one queued, changes, but for one that a release before #279 queued, and a try that runs past its own timeout; nor is it empty where, during a rollout from such a release, a last pass that its worker queued ended the erasure early ([guide](guides/use-an-identity-provider.md#delete-a-user)).
- **What stays:** backups, sent emails in mailboxes and at the email provider, logs and telemetry, the records of changes that name the user, the erasure's own included ([ADR 0041](adr/0041-record-changes-to-who-may-do-what.md)), the address in a dead erasure job until an admin retries or deletes it, however long that takes, and the id of a deleted admin in the rollouts they changed last (`updated_by`); and, until they expire, their id on the list of revoked tokens, the orders cache's entry for them, and the counts of attempts at their email or id ([ADR 0038](adr/0038-limit-attempts.md)).
- **Where a company's own provider signs people in** through your identity provider, and still would, block them at yours instead of deleting them there, or they come back as a new user ([guide](guides/use-an-identity-provider.md#when-someone-leaves-a-company)).

A new module that keeps users' data adds an eraser ([add a module](guides/add-a-module.md#6-erase-a-deleted-users-data)).

## Composition root

`server` is the only crate that sees everything:

- `src/modules.rs` builds every use case with concrete adapters: `Modules::postgres(resources, email, blobs, job_queue, settings, clock)` in production, where `resources` holds each module's database and cache, and `Modules::in_memory(email, clock)` for tests and demos (`Modules::in_memory_with(settings, email, blobs, clock)` for other settings, such as an identity provider's, or a blob store a test reads). `Settings::authentication` says who keeps the accounts: this server, which signs its own tokens, or an identity provider, whose keys `OidcTokens` fetches before the modules start. Both install the built-in roles and policies. `catalog()` collects what each module can be asked (`MODULE_ACCESS`), `feature_catalog()` every feature the modules declare (`FEATURES`), `job_catalog()` every kind of job (`JOBS`), with each module's `job_handlers()`, `wire` the modules' `UserEraser`s, in the order they run, and `migrations()` lists every module by name, with its migrations.
- `src/bridges/` answers one module's ports with another module's contracts, one file per module whose ports it answers.
- `src/openapi.rs` merges each module's REST router, an `OpenApiRouter` that holds each route with its entry in the OpenAPI document, and finishes the document with `web::ApiConventions` ([ADR 0078](adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)).
- `src/app.rs` mounts those routes, the document at `GET /api/openapi.json` when `APP_OPENAPI` is on, `/graphql` and the health probes, and adds middleware.
- `src/graphiql.rs` serves GraphiQL's page, `graphiql.html`, the repository's own, under a Content Security Policy, at `GET /graphql`, only with `APP_GRAPHIQL=true` ([ADR 0076](adr/0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md)).
- `src/health.rs` answers the probes, for `bento serve` beside the API and for `bento work` on a port of its own, and holds the `Heartbeat` that each of the workers' loops beats: the job worker's, and the sweeper's search for overdue emails.
- `src/auth.rs` is the middleware that turns a request's access token and address into its `Actor`.
- `src/features.rs` counts what the modules ask of `kernel::FeatureFlags`.
- `src/graphql.rs` merges each module's query and mutation objects into one schema (`MergedObject`), and `src/graphql_telemetry.rs` gives each operation its span and its duration.
- `src/jobs.rs` holds `TracedJobs`, the `kernel::Jobs` that every module gets, and the `Worker` that runs their jobs, and `src/backlogs.rs` measures how many of them wait or are dead, and how many emails wait.
- `src/retention.rs` holds the `Sweeper`, which deletes what the modules keep past its retention period ([Data](#data)), and queues a job for each email that is overdue ([Notifications](#notifications)).
- `src/seed.rs` signs up an admin and five customers in an empty development database, as the system, and places their orders, as each of them ([ADR 0129](adr/0129-let-seed-act-as-the-users-it-creates.md)).
- `src/main.rs` reads configuration, picks the email transport, the file storage and the job queue, connects every module to its database and cache, migrates, then serves (`bento`), runs only the background workers (`bento work`: the jobs, which send the emails too, and the sweep of old rows), only migrates (`bento migrate`), lists each module's migrations and which have run (`bento migrations`) or the API's routes (`bento routes`), gives a user a role (`bento grant-role <user-id> <role>`), attaches a policy to a role or detaches it (`bento attach-policy <role> <policy>`, `bento detach-policy <role> <policy>`), lists, shows, retries or deletes the jobs that died (`bento dead-jobs`), sets who a feature is on for (`bento set-rollout <feature> <rollout>`), or fills an empty development database (`bento seed`).

## Data

- **PostgreSQL, one schema per module.** A module's tables and its migration history (`<module>._sqlx_migrations`) live in its own schema, configured in `infrastructure/sqlx.toml`. Migration versions never collide across modules.
- **No cross-module joins or foreign keys.** A module refers to another module's data by id only (`orders.customer_id`), and asks about it through a port of its own, which a bridge answers.
- **Migrations** are SQL files in `infrastructure/migrations/`, embedded into the binary at compile time (`sqlx::migrate!`). A module's `infrastructure/build.rs`, which the architecture check asks for, has Cargo compile them in again when one is added ([ADR 0055](adr/0055-a-build-script-watches-the-migrations.md)). They are applied at startup (`DATABASE_RUN_MIGRATIONS=true`) or with `bento migrate`, in the order given by `server::migrations()`, each module's to its own database. `bento migrations` lists them, and which have run ([how migrations run](guides/change-the-database-schema.md#how-migrations-run)). Each one must keep the running release working, since it runs while that release serves: [Change the database schema](guides/change-the-database-schema.md) has the rules, which `cargo xtask migrations` checks.
- **Runtime-checked queries** (`sqlx::query_as` and `FromRow`), so building never needs a database. Postgres tests cover the SQL. See [ADR 0005](adr/0005-postgres-schema-per-module.md).
- **Time** comes from `Clock`, as a `kernel::Timestamp`, which `platform::database::PgTimestamp` binds and reads ([ADR 0058](adr/0058-hold-times-in-the-kernels-own-types.md)). `SystemClock` truncates to microseconds, Postgres' precision, so values survive a round trip.
- **Lists seek, never skip.** A list is ordered by a unique key, its time and then its id, and an index in that order lets Postgres go straight to the cursor (`(customer_id, placed_at, id)` for a customer's orders). `platform::database::push_page` writes the condition, the order and the limit ([Lists](#lists)).
- **Identity stores hashes.** Passwords use Argon2id; refresh and email-link tokens use SHA-256. The notifications outbox keeps an email's body, which may hold a verification or reset link, until the email is sent or given up on, and then empties it. Anyone who can read a pending email's body can use its link.
- **File contents are not in Postgres.** They are in the blob store (`FILES_STORAGE`); the files table holds each file's key into it.
- **Deleting a user erases them in every schema**, and their files' contents in the blob store, each module its own ([Erasing a user](#erasing-a-user)).
- **What stopped being needed is deleted after a retention period** ([ADR 0039](adr/0039-delete-rows-past-their-retention-period.md)). Each module deletes its own rows, through a use case that only the system runs, and the `Sweeper` (`server/src/retention.rs`), a background worker, runs them as each instance starts and every hour:

  | Rows | Deleted once this long has passed | Since |
  | --- | --- | --- |
  | Refresh tokens and email links' tokens, used or not | `AUTH_TOKEN_RETENTION_DAYS` (30) | they expired |
  | Client secrets | `AUTH_TOKEN_RETENTION_DAYS` (30) | they expired or were revoked |
  | Emails sent or given up on | `MAIL_RETENTION_DAYS` (30) | the last try |
  | Dead jobs | `JOBS_DEAD_RETENTION_DAYS` (90) | they died |
  | The users module's records of erasures that have ended | The longest a request or a try of a job may run, and a minute: no setting of its own | the erasure ended, by the users database's clock ([ADR 0094](adr/0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)) |

  Each use case deletes up to 1000 rows that no other instance holds (`FOR UPDATE SKIP LOCKED`), and the sweeper runs it again while its batch is full, so instances share a backlog and never wait for each other. It logs how many rows it deleted from each table, never what they held. A reused refresh token is caught until its row is deleted; after that it is refused as unknown, without ending its session. Users, orders, files, credentials, rollouts and grants are kept until someone deletes them, or the user they belong to ([Erasing a user](#erasing-a-user)). So is the dead job of an erasure, `users:EraseUserData`, `files:EraseOwnerFilesUntil` or `files:EraseOwnerFiles`, until an admin retries or deletes it: it is all that is left to finish the erasure.

## Databases and caches per module

Every module connects to the central database and cache server by default, and any module can be given its own ([ADR 0012](adr/0012-module-resources.md)).

```mermaid
flowchart LR
    users & orders & access & identity & notifications --> central[("central database<br/>DATABASE_URL")]
    central -.->|replicates| replica[("replica<br/>DATABASE_READ_URL")]
    users & orders -.->|lists| replica
    files --> own[("files' own database<br/>FILES_DATABASE_URL")]
```

- **Databases.** A module's schema and migration history are in the central database (`DATABASE_URL`), or in its own (`<MODULE>_DATABASE_URL`). Moving a module to its own database changes nothing in its code, because no module queries another's tables (rule 4 of AGENTS.md); its migrations run there.
- **Writer and reader.** Postgres adapters take a `platform::database::Database`. Writes, and reads that must see them, go to `writer()`. Reads that may be a moment behind go to `reader()`: today, the lists of users, orders, files, dead jobs and a group's members, and the records of changes. The reader is `DATABASE_READ_URL`, a replica such as an Aurora reader endpoint, if it is set; a module with its own database reads from it, or from `<MODULE>_DATABASE_READ_URL`. With no replica, the reader is the writer. A replica that lags means a new order can be missing from a list for that long, but not from its own customer's: see the next point. Reads that decide what a caller may do never use it. A replica must also hold each table read there, and let the reader's login read it: the one list of changes reads every module's records on each page, and fails while one module's reader cannot, which `/health/ready` does not check ([RB-03](product/runbook.md#rb-03-check-health) step 9).
- **A caller reads their own writes.** For `DATABASE_READ_YOUR_WRITES_SECS` (5 by default) after a signed-in caller's request that may have written, `reader()` answers the writer for that caller's requests, in every module, so that their next list shows what they wrote while the replicas catch up; other callers' reads still go to the replicas ([ADR 0087](adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)). A request may have written when its method is not `GET`, `HEAD`, `OPTIONS` or `TRACE`, or when it is a `POST /graphql` whose document defines a mutation, unless it was refused (4xx); such a request reads from the writers itself, with the operations batched with a mutation. `server/src/read_your_writes.rs` opens the window after it, under the caller's principal id, in the cache that every instance shares (`CACHE_URL`, on its writer, never `CACHE_READ_URL`; without one, each instance's memory, which suits one instance), and runs the caller's next requests within `platform::database::reading_from_writer` while it is open. That costs each signed-in caller's request one read of the cache; when the cache cannot answer, their reads go to the writers, which are always current, and a WARN says so as that starts, as another does when the cache cannot keep a window, which is then lost. Without a replica, or with the setting at 0, nothing asks the cache, and nothing changes. Set it longer than the replicas lag: once it closes, the caller's lists read a replica again. So they do once the cache has lost the window, which it could not store, or evicted, or lost in a restart or a failover, and after a write that an instance of the previous release served during a rollout. Anonymous requests, such as signing up, open no window, and nor do background jobs or the commands.
- **Pools.** There is one pool, of `DATABASE_MAX_CONNECTIONS`, per distinct URL, so modules on the same database share it, whatever variable names it. A full pool fails the requests that wait 5 seconds for a connection, and readiness with them. [Run the image](guides/run-the-image.md#4-count-the-databases-connections) says how to count what a deployment opens.
- **Poolers.** PgBouncer, in transaction mode, or RDS Proxy may stand between the pools and Postgres ([how](guides/run-the-image.md#5-put-a-connection-pooler-in-front-of-postgres), [ADR 0113](adr/0113-size-each-database-pool-and-run-behind-a-pooler.md)). They give a connection to another client after each transaction, so adapters keep nothing in a session. A pooler must also keep its clients' prepared statements apart, by names of its own, or requests could run each other's: each command checks that as it starts, and refuses a URL with `statement-cache-capacity=0`, which would take the names away ([ADR 0125](adr/0125-refuse-to-start-where-requests-could-run-each-others-statements.md)). Only a command that migrates holds locks in its session: it connects to Postgres itself, and stops behind a pooler in transaction mode.
- **Isolation level.** Adapters count on Postgres's default, `READ COMMITTED`: once a statement has waited for a lock, the next ones see what was committed during the wait. At a higher level they do not, so a session could outlive its sign-out. So each command stops as it starts where the server, a database or the role has another `default_transaction_isolation` ([ADR 0130](adr/0130-refuse-to-start-where-postgres-runs-transactions-at-another-isolation-level.md)).
- **Caches.** `platform::cache::Cache` is a port: bytes under keys, each with a time to live. Without `CACHE_URL`, each module caches in the process's memory (`MemoryCache`). With it, modules share a server with the Redis protocol, without cluster mode (`RedisCache`: Redis or Valkey, or an ElastiCache node-based cluster with cluster mode disabled), reading from `CACHE_READ_URL` if set, and keys are prefixed with the module's name, so modules never see each other's entries. A module can have its own: `<MODULE>_CACHE_URL`, `<MODULE>_CACHE_READ_URL`. None of these servers may be MemoryDB, ElastiCache Serverless or a cluster of several shards, since the client does not speak the Cluster protocol: a key whose hash slot another shard holds is refused, with `MOVED`, and never cached. A cluster of one shard works through its primary alone, and not for the identity module ([ADR 0104](adr/0104-run-every-modules-cache-server-without-cluster-mode.md), [KI-30](product/known-issues.md#ki-30-the-identity-modules-cache-server-in-cluster-mode)). A read from a replica can return a value that a `set` or `delete` has just replaced, so cache only entries that never change once set, or that may be that old for their time to live. An adapter that caches takes its module's `Arc<dyn Cache>`, which `server` gives it: `resources.module("<module>")?.cache` in `Modules::postgres`, and a `MemoryCache` in `Modules::in_memory`.
- **A cache may forget anything.** An adapter that caches treats a failed cache like a miss and answers from its source. A Redis command has 500 ms from when it is sent: at most 256 are under way at once on each connection, and the others wait for a place, a cached value for 50 ms at most, after which it is a miss, and any other command for 2 s, after which it fails alone, with a WARN once every 5 s at most. What is sent runs to its end, even when the request that asked for it has gone. One whose connection was lost, as when the server restarted or closed an idle one, is sent again within them, once, on a new connection, so send nothing that does harm twice. After a command that gets no answer, because no connection can be made, no reply comes in time, or the server says to try again, as while it loads its data, the cache is skipped for 5 s; then one command tries it, and the others are skipped until it answers. So an outage costs requests almost nothing. It is logged when it starts and when it ends. A connection that is lost without a word, as when a load balancer forgets it, is given up after 5 s in use, on Linux, or about a minute idle, not after the 15 minutes or so that Linux takes by default ([ADR 0084](adr/0084-limit-requests-to-every-route.md)). After a failover, the server that a connection leads to may live on as a replica: when it answers as one, or that it is loading its data, as one that copies its new primary's does, the client connects again, to where the URL leads by then, and sends the command once more ([ADR 0099](adr/0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md)). A command that the server refuses, as with an ACL's `NOPERM` or `ERR unknown command`, gets an answer: it fails alone, and skips nothing. It is logged at WARN, with the variable and what the server answered, once every 5 s at most for each cache, since an adapter that caches logs a cache's error only at DEBUG ([ADR 0096](adr/0096-pause-the-cache-only-when-its-server-does-not-answer.md)). The example is `orders_infrastructure::CachedCustomerDirectory`: it remembers in orders' cache which customers exist, so placing orders asks the users module once per customer, and it passes the same contract as the directory it wraps.
- **What is not a cache.** The identity module keeps the list of revoked access tokens on its cache server, but not through the `Cache` port: an entry it lost would let a revoked token back in. It runs commands through `ModuleResources::cache_server`, on the writer, never a replica, and an error fails the request that carries a token instead of counting as a miss. That has a connection of its own, on a thread that serves no requests, so that neither other modules' cached values nor a flood that keeps the server's other threads busy makes an answer late: one late answer would fail every request with a token for 5 s ([ADR 0132](adr/0132-check-tokens-over-a-connection-and-a-thread-of-their-own.md)). Without a cache server, the list is in the process's memory, which suits one instance only. `serve` and `work`, which use the list, warn as they start when the cache server may evict keys (`maxmemory-policy` other than `noeviction`), and when it does not say, as ElastiCache and MemoryDB, which refuse `CONFIG`, do not ([ADR 0026](adr/0026-revoke-access-tokens.md), [run the image](guides/run-the-image.md#3-run-it-in-kubernetes)). They also run the list's script on one key of each kind that it writes, `identity:revoked:session:<id>` and `identity:revoked:principal:<id>`, each for a fresh id and for a second, and stop when the server refuses it on either, as one whose ACL does not allow `EVAL`, or `PTTL` and `SET` on that kind of key, does: each sign-out and deletion of a user would fail there ([ADR 0074](adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)). Where this server keeps the accounts and a limit on attempts is on, they run the script that counts attempts too, once, on a key of the kind that the counts use, `identity:attempts:<hex>`, for a second, and stop when the server refuses it, as one whose ACL does not allow `EVAL`, or `GET`, `INCR`, `PTTL` and `PEXPIRE` on that kind of key, does: each sign-in, sign-up, request for a link and request for a service account's token would fail there ([ADR 0096](adr/0096-pause-the-cache-only-when-its-server-does-not-answer.md)). Where it keeps the accounts and a limit on requests is on, `serve`, which counts them, runs the same script on a key of theirs, `server:requests:<hex>`, and stops in the same way: every request that a limit counts would fail there. Attempts, signed-in callers' requests and anonymous ones' are each counted over a connection of their own, with a pause of its own, on the same thread (`Resources::cache_server_apart`), so that a flood's counts hold up neither the list nor each other ([ADR 0084](adr/0084-limit-requests-to-every-route.md)). For the same reason, what a flow asks of the list before it issues an access token goes over another. The identity module's cache server, `IDENTITY_CACHE_URL`'s or else `CACHE_URL`'s, must also run without cluster mode, in which a server refuses a command whose keys are in more than one hash slot: the list is checked with one `MGET` of three or four keys, and the limits on attempts count a sign-in against two keys in one script, so there every request with a token, signing in and asking for a reset fail ([ADR 0038](adr/0038-limit-attempts.md), [KI-30](product/known-issues.md#ki-30-the-identity-modules-cache-server-in-cluster-mode)). Redis or Valkey, with or without replicas, or an ElastiCache node-based cluster with cluster mode disabled, can keep them, set to `noeviction`; MemoryDB, ElastiCache Serverless and ElastiCache with cluster mode enabled run in cluster mode, and are not supported for it. Where this server keeps the accounts, `serve` and `work` read the list as they start, so they stop there. Behind an identity provider, they run only the list's script, on one key at a time, which a server that holds every hash slot runs; one that shares the slots with others refuses, with `MOVED`, a key whose slot another holds, so most starts stop there. A sign-out, a password reset, a reuse of a refresh token or a revocation of a client secret that the list refuses while instances run still fails, and queues an `identity:ListRevokedTokens` job, which lists its sessions at its first try after the list answers, for what is left of the hour and a minute they would have been listed from when the write failed, though where another run of the server answers meanwhile, the list begins again, as below, and refuses them already; a sign-out, a reuse or a revocation that finds them ended already, as a client that tries again does, fails too, but queues no other job, while a reset's link works once, and a reset with a new link passes every session with live tokens again, and queues a job of its own ([ADR 0093](adr/0093-list-revoked-tokens-later-when-the-list-cannot.md)). A request dropped before it queues its job, as when its client disconnects, it times out or its instance stops, leaves none, and logs nothing: its tokens work until they expire, unless it is done again once the list answers.
- **The list of revoked tokens counts only on the run of its server that it began on** ([ADR 0099](adr/0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md)). A server that crashed loads its last snapshot, and one restored from a backup, or a replica that lagged and took over, has older data too: any of them may miss the tokens revoked last. So each check of a token reads when the list began, and on which run of the server, with the token's entries, and asks the server for its role and its `run_id`, which it draws as its process starts, all in one round trip. On another run, the list begins again: each token issued before gets one 401, and its client refreshes. Each flow that issues an access token has the list begin first, so that the token works at once; while the list cannot answer, it is issued all the same. A replica's answer is not used. Where the server refuses to write, as one that has just taken over may, each instance begins the list for itself, until it has begun on the server, unless the server does not say when it began before, as a new one: there, every request with a token fails until it writes. Where this server keeps the accounts, `serve` and `work` read the list as they start too, and stop when the server refuses that, as one in cluster mode, or whose ACL does not allow `INFO`, does, or when its `INFO` names no `run_id`.
- **Other services** a module alone uses are configured with variables named after it, as `FILES_S3_BUCKET` and `FILES_S3_ENDPOINT` are.
- **Startup and readiness.** Before it serves, the server checks every distinct database, writers and readers, and stops with an error that names the variable of one that does not answer, that runs transactions at another isolation level, or whose pooler could mix up its clients' statements, or cannot take the migrations that the command would run, never its URL. `/health/ready` checks that the same databases answer. Caches are checked at startup too, but one that does not answer is only logged: a cache outage must not stop instances from starting or take them out of service. Requests without a token work through it, but for the account flows and the token endpoint, whose attempts are counted on the identity module's cache server ([ADR 0038](adr/0038-limit-attempts.md)); those, and requests with a token, fail while it does not answer. A cache URL that cannot be parsed does stop the server, and one that would send its password in clear to another machine is warned of ([configuration](#configuration)). With `FILES_STORAGE=local`, `serve` and `work` write a file in `FILES_LOCAL_DIR` and remove it before they connect to anything, and stop if they cannot, as in a read-only container without a volume. The one-off commands store no files, and do not check. A command reaches, as it starts, only the services it uses: `serve` reaches the identity provider and RabbitMQ, when they are configured, and stops if it cannot; `work` reaches RabbitMQ but not the provider, since it checks no token; the other commands reach neither, so that access can be repaired during their outage, and `routes` reaches nothing. `dead-jobs retry` and `seed` reach RabbitMQ once they have a job to queue: without it, `retry` fails, and the emails of `seed`'s sign-ups wait in the outbox.
- **Serving.** `bento serve` reads each connection with a header-read timeout (`APP_HEADER_READ_TIMEOUT_SECS`, 30 seconds by default), so a connection that opens and then sends its request headers slowly, or not at all, is closed rather than held open. The per-request timeout (`APP_REQUEST_TIMEOUT_SECS`) starts only once a request has been read, so it does not cover a connection that has sent no full request; the header-read timeout does, and also bounds how long a kept-alive connection may sit idle between requests. `bento serve` serves HTTP/1 only ([ADR 0123](adr/0123-serve-http1-only.md)): HTTP/2 is not served, because once an HTTP/2 connection had sent its first request it kept its slot under the cap with no timeout. At most `APP_MAX_CONNECTIONS` (1024 by default) connections are served at once: once that many run, no more are accepted until one ends. Together these bound a slow-connection denial of service at the server itself, whether or not a reverse proxy in front also limits connections ([ADR 0098](adr/0098-time-out-and-cap-connections-when-serving.md)).
- **Stopping.** On SIGTERM or Ctrl-C, `bento serve` tells the workers beside it to stop, then answers `/health/ready` with 503 for `APP_SHUTDOWN_DELAY_SECS` (0 by default, 5 in the image) while it still serves every request, so that load balancers stop sending it requests first. Then it stops accepting connections, finishes the requests in flight, waits for the workers to end what they have in hand, and exits ([ADR 0044](adr/0044-drain-probe-workers-and-name-the-commit.md)). What the job worker has in hand is the tries that run, an email's among them: each ends within its kind's timeout, 60 seconds by default, and then the queue takes back the jobs to try again. The sweeper ends the batch it is deleting and the job it is queuing, and gives back the overdue emails that have yet to get one, for another instance to find. Last, the process waits up to 6 seconds for the jobs still being queued, such as those of the emails that the last requests sent.
- **The workers' probes.** `bento work` serves no API. With `APP_HEALTH_PORT`, it answers `/health/live` and `/health/ready` on that port, and nothing else. Liveness fails when the job worker's loop has ended or has not gone round in a minute: its claims on SQS or RabbitMQ take no more jobs after 45 seconds. It also fails when the search for overdue emails has ended or has not gone round in 10 minutes. Readiness fails when a database does not answer, until the job worker's first claim reaches the queue, whenever its last claim failed, and from the moment it is told to stop. While every slot runs a job, the worker claims nothing, and readiness keeps the answer of its last claim.

| A module's | Comes from | Or else |
| --- | --- | --- |
| database | `<MODULE>_DATABASE_URL` | `DATABASE_URL` |
| replica | `<MODULE>_DATABASE_READ_URL` | its own database if it has one; else `DATABASE_READ_URL`; else the database |
| cache | `<MODULE>_CACHE_URL` | `CACHE_URL`; else memory |
| cache replica | `<MODULE>_CACHE_READ_URL` | its own cache if it has one; else `CACHE_READ_URL`; else the cache |

In memory, each module's cache holds at most 10,000 entries (`MemoryCache::DEFAULT_CAPACITY`). A full one makes room by dropping its expired entries, or else the one closest to expiring.

To add a cache, follow [Cache what a module reads](guides/cache-what-a-module-reads.md), which also says which of the common caching strategies fit.

## Errors

One error type, `kernel::AppError`, flows from ports through use cases to the transports. It carries a kind, a stable code (`users.email_taken`) and a message ([ADR 0006](adr/0006-one-error-model.md)).

| `ErrorKind` | HTTP | GraphQL `extensions.code` |
| --- | --- | --- |
| `Validation` | 422 | `BAD_USER_INPUT` |
| `TooLarge` | 413 | `BAD_USER_INPUT` |
| `NotFound` | 404 | `NOT_FOUND` |
| `Conflict` | 409 | `CONFLICT` |
| `Unauthorized` | 401 | `UNAUTHENTICATED` |
| `Forbidden` | 403 | `FORBIDDEN` |
| `TooManyRequests` | 429, with `Retry-After` | `TOO_MANY_REQUESTS`, with `retryAfter` |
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

Malformed REST requests are rejected in the same format: `request.invalid_body`, `request.invalid_path`, `request.invalid_query`, `page.invalid_limit`, and `request.too_large` (413) if a body frame would push the total over the route's limit: 64 KiB (`MAX_BODY_BYTES` in `server/src/app.rs`), or `FILES_MAX_BYTES` for an upload. So is what HTTP itself refuses, before any use case runs (`server/src/app.rs`): a path that no route has, 404 `request.unknown_route`; a method that the route does not take, 405 `request.method_not_allowed`, whose `Allow` header lists those it takes; a request past the limits on requests, 429 `request.too_many_requests`; and a request that runs out of time, 503 `request.timeout`. Two answers take another format: the OAuth token endpoint's own errors, OAuth's, and the readiness probe's 503, `{"status": "unavailable"}`, or `{"status": "stopping"}` once the server is stopping. A request that hyper cannot parse, such as one whose headers are too large, gets hyper's own 400, 414 or 431, with no body, before the router sees it. A use case behind a feature that is off for the caller answers `feature.unavailable` (404). Internal errors are logged with their source at the edge (`shared/web`), with each cause's message and never a cause's `Debug`, which for a database error quotes the row's values; clients only ever see "internal error".

Two codes come from the kernel and appear everywhere: `authentication.required` (401: sign in first) and `authorization.denied` (403: no policy allows it, or one denies it, as `detail` says). A 401 response carries `WWW-Authenticate: Bearer`.

A caller that tried too often gets `TooManyRequests` (`AppError::too_many_requests`), which carries how long to wait: REST's `Retry-After` header and GraphQL's `extensions.retryAfter` give it in whole seconds, rounded up. The identity module's `identity.too_many_attempts` uses it ([ADR 0038](adr/0038-limit-attempts.md)), and so does the server's `request.too_many_requests`, past the limits on requests, which adds the `RateLimit-Policy` and `RateLimit` headers ([ADR 0084](adr/0084-limit-requests-to-every-route.md)).

## Telemetry

Code records what happens with `tracing`, in any layer, and `platform::telemetry` sends it where the configuration says ([ADR 0017](adr/0017-observability.md)):
- **stdout** always gets the log, or stderr in a command that runs once, whose stdout holds its answer alone;
- **OpenTelemetry** sends traces, metrics and logs over OTLP once an endpoint is set;
- **Sentry** gets errors and panics once `SENTRY_DSN` is set.

Every export names the service, `service.name` and `service.version`, the process, `service.instance.id`, a UUID of its own, and, when the build named it in `GIT_COMMIT`, as the image's does, the commit, `vcs.ref.head.revision`; Sentry's release is then `bento@<version>+<commit>` ([ADR 0044](adr/0044-drain-probe-workers-and-name-the-commit.md)). Metrics use OpenTelemetry's API, which only adapters and `server` may use. Every request is a server span named after its route (`GET /api/v1/orders/{id}`), which continues the caller's trace. Its duration goes into `http.server.request.duration`. Each GraphQL operation is a span inside its request's, named after its type, and its duration goes into `api.graphql.operation.duration`; both say why a failed one failed, since it answers 200 ([ADR 0111](adr/0111-give-each-graphql-operation-a-span-and-a-duration.md)). An internal error becomes a Sentry issue, with the request's ID and trace. Each try of a background job is a consumer span, `job <kind>`, in a trace of its own that links to the one that queued the job; its duration goes into `jobs.try.duration`. Gauges say how many jobs wait, for how long, and how many are dead ([ADR 0112](adr/0112-measure-the-backlogs-of-jobs-and-of-email.md)). Each attempt refused past its limit is counted in `identity.attempts.refused`, by `flow`, and each check of a feature in `features.checks`, by feature and answer. The names of spans, metrics and attributes are [promised](product/observability-plan.md#stable-names) across releases ([ADR 0110](adr/0110-promise-the-names-of-spans-metrics-and-attributes.md)). A request refused past the limits on requests is a 429 of its route in `http.server.request.duration`, and an INFO event, `too many requests: refused; …`, with its bucket, which names a route, once every 5 seconds at most for each bucket. [guides/observability.md](guides/observability.md) has the settings for each backend.

## HTTP surface

| Method | Path | Caller: the action, and who the built-in policies allow it | |
| --- | --- | --- | --- |
| `POST` | `/api/v1/auth/sign-up` | anyone | Create an account and sign in (201) |
| `POST` | `/api/v1/auth/sign-in` | anyone | Start a session |
| `POST` | `/api/v1/auth/refresh` | anyone | Exchange a refresh token for new tokens |
| `POST` | `/api/v1/auth/sign-out` | anyone | End a session (204) |
| `POST` | `/api/v1/auth/sign-out-others` | anyone | End every other session of the user whose refresh token is sent (204) |
| `POST` | `/api/v1/auth/verify-email` | anyone | Confirm an email address with the emailed token (204) |
| `POST` | `/api/v1/auth/resend-verification` | signed in | Email a new verification link (204) |
| `POST` | `/api/v1/auth/request-password-reset` | anyone | Email a reset link, if the address has an account (always 202) |
| `POST` | `/api/v1/auth/reset-password` | anyone | Set a new password with the emailed token (204) |
| `POST` | `/api/v1/auth/token` | a service account's id and client secret | An access token, by OAuth's client credentials grant: form-encoded, answered in OAuth's format, not this API's |
| `GET` | `/api/v1/users/me` | signed in | The caller |
| `GET` | `/api/v1/users/{id}` | `users:GetUser`: yourself | Get a user |
| `GET` | `/api/v1/users?limit&after&before` | `users:ListUsers`, then `users:ListUsers` and `users:GetUser` on each user of the page | A page of users ([Lists](#lists)); 403 if it holds a user and the caller may not read users |
| `DELETE` | `/api/v1/users/{id}` | `users:DeleteUser`: admins only | Delete a user: the account at once, the rest of their data in every module by a job (204; [Erasing a user](#erasing-a-user)) |
| `GET` | `/api/v1/policies` | `access:ListPolicies`, then `access:ListPolicies` and `access:GetPolicy` on each policy | List policies, with their documents; 403 if the caller may not read policies |
| `GET` | `/api/v1/policies/{name}` | `access:GetPolicy` | Get a policy |
| `PUT` | `/api/v1/policies/{name}` | `access:PutPolicy` | Create a policy, or replace its description and document |
| `DELETE` | `/api/v1/policies/{name}` | `access:DeletePolicy` | Delete a policy that is attached to no role, group, user or service account (204) |
| `GET` | `/api/v1/roles` | `access:ListRoles` | List roles and their policies |
| `PUT` | `/api/v1/roles/{role}` | `access:PutRole` | Create a role, or change its description |
| `DELETE` | `/api/v1/roles/{role}` | `access:DeleteRole` | Delete a role; its holders lose it (204) |
| `PUT` | `/api/v1/roles/{role}/policies/{policy}` | `access:AttachRolePolicy` | Attach a policy to a role (204) |
| `DELETE` | `/api/v1/roles/{role}/policies/{policy}` | `access:DetachRolePolicy` | Detach it (204) |
| `GET` | `/api/v1/users/{id}/roles` | `access:ListUserRoles`: yours | A user's roles |
| `PUT` | `/api/v1/users/{id}/roles/{role}` | `access:AssignRole` | Give a user a role (204) |
| `DELETE` | `/api/v1/users/{id}/roles/{role}` | `access:RevokeRole` | Take it away (204) |
| `GET` | `/api/v1/users/{id}/groups` | `access:ListUserGroups`: yours | A user's groups |
| `GET` | `/api/v1/users/{id}/policies` | `access:ListUserPolicies`: yours | The policies attached to a user |
| `PUT` | `/api/v1/users/{id}/policies/{policy}` | `access:AttachUserPolicy` | Attach a policy to a user (204) |
| `DELETE` | `/api/v1/users/{id}/policies/{policy}` | `access:DetachUserPolicy` | Detach it (204) |
| `GET` | `/api/v1/service-accounts?limit&after&before` | `identity:ListServiceAccounts`, then `identity:ListServiceAccounts` and `identity:GetServiceAccount` on each service account of the page | A page of service accounts, the newest first ([Lists](#lists)); 403 if it holds one and the caller may not read service accounts |
| `POST` | `/api/v1/service-accounts` | `identity:CreateServiceAccount` | Create a service account (201) |
| `GET` | `/api/v1/service-accounts/{id}` | `identity:GetServiceAccount`: itself | Get a service account |
| `DELETE` | `/api/v1/service-accounts/{id}` | `identity:DeleteServiceAccount` | Delete it, its secrets and what it was given (204) |
| `GET` | `/api/v1/service-accounts/{id}/secrets` | `identity:ListClientSecrets`: its own | Its client secrets that work, the newest first: when each expires and was last used, never the secret |
| `POST` | `/api/v1/service-accounts/{id}/secrets` | `identity:CreateClientSecret`: its own | Create a client secret, returned this once (201); at most two work |
| `DELETE` | `/api/v1/service-accounts/{id}/secrets/{secret}` | `identity:RevokeClientSecret`: its own | Revoke it, at once (204) |
| `GET` | `/api/v1/service-accounts/{id}/roles` | `access:ListUserRoles` | A service account's roles |
| `PUT` | `/api/v1/service-accounts/{id}/roles/{role}` | `access:AssignRole` | Give a service account a role (204) |
| `DELETE` | `/api/v1/service-accounts/{id}/roles/{role}` | `access:RevokeRole` | Take it away (204) |
| `GET` | `/api/v1/service-accounts/{id}/groups` | `access:ListUserGroups` | A service account's groups |
| `GET` | `/api/v1/service-accounts/{id}/policies` | `access:ListUserPolicies` | The policies attached to a service account |
| `PUT` | `/api/v1/service-accounts/{id}/policies/{policy}` | `access:AttachUserPolicy` | Attach a policy to a service account (204) |
| `DELETE` | `/api/v1/service-accounts/{id}/policies/{policy}` | `access:DetachUserPolicy` | Detach it (204) |
| `GET` | `/api/v1/groups` | `access:ListGroups` | List groups, with their roles and policies |
| `PUT` | `/api/v1/groups/{group}` | `access:PutGroup` | Create a group, or change its description |
| `DELETE` | `/api/v1/groups/{group}` | `access:DeleteGroup` | Delete a group; its members lose what it gave them (204) |
| `GET` | `/api/v1/groups/{group}/members?limit&after&before` | `access:ListGroupMembers` | A page of a group's members, the most recently added first ([Lists](#lists)) |
| `PUT` | `/api/v1/groups/{group}/members/{id}` | `access:AddGroupMember` | Add a user or a service account to a group (204) |
| `DELETE` | `/api/v1/groups/{group}/members/{id}` | `access:RemoveGroupMember` | Take them out (204) |
| `PUT` | `/api/v1/groups/{group}/roles/{role}` | `access:AssignGroupRole` | Give a group a role (204) |
| `DELETE` | `/api/v1/groups/{group}/roles/{role}` | `access:RevokeGroupRole` | Take it away (204) |
| `PUT` | `/api/v1/groups/{group}/policies/{policy}` | `access:AttachGroupPolicy` | Attach a policy to a group (204) |
| `DELETE` | `/api/v1/groups/{group}/policies/{policy}` | `access:DetachGroupPolicy` | Detach it (204) |
| `GET` | `/api/v1/access/changes?actor&principal&resource&limit&after&before` | `access:ListChanges` | A page of the records of who changed policies, roles, groups and what principals hold, and when, the newest first ([Lists](#lists)) |
| `GET` | `/api/v1/identity/changes?actor&principal&resource&limit&after&before` | `identity:ListChanges` | A page of the records of who created and deleted service accounts, and created and revoked their secrets, and when, the newest first |
| `GET` | `/api/v1/audit/changes?actor&principal&resource&limit&after&before` | `audit:ListChanges`, `access:ListChanges`, and `identity:ListChanges` while this server keeps the accounts | A page of every module's records of changes, merged into one list, the newest first ([ADR 0047](adr/0047-one-list-of-every-modules-changes.md)) |
| `POST` | `/api/v1/orders` | `orders:PlaceOrder`: for yourself | Place an order for the caller |
| `GET` | `/api/v1/orders?customerId&limit&after&before` | `orders:ListOrders`, then `orders:ListOrders` and `orders:GetOrder` on each order of the page: yours | A page of a customer's orders (the caller's by default); 403 if it holds an order the caller may not read |
| `GET` | `/api/v1/orders/{id}` | `orders:GetOrder`: yours | Get an order |
| `POST` | `/api/v1/orders/{id}/cancel` | `orders:CancelOrder`: yours | Cancel an order |
| `POST` | `/api/v1/orders/{id}/reorder` | `orders:GetOrder`, then `orders:PlaceOrder`: yours; behind `orders:Reorder` | Place the same order again (201) |
| `POST` | `/api/v1/files?name` | `files:UploadFile`: for yourself | Upload the body as a file of the caller's (201); its `Content-Type` is the file's |
| `GET` | `/api/v1/files?ownerId&limit&after&before` | `files:ListFiles`, then `files:ListFiles` and `files:GetFile` on each file of the page: yours | A page of an owner's files (the caller's by default); 403 if it holds a file the caller may not read |
| `GET` | `/api/v1/files/{id}` | `files:GetFile`: yours | Get a file's record |
| `GET` | `/api/v1/files/{id}/content` | `files:GetFile`: yours | Download its content, as an attachment |
| `DELETE` | `/api/v1/files/{id}` | `files:DeleteFile`: yours | Delete it: the record at once, the content by a job (204) |
| `GET` | `/api/v1/features` | `features:ListFeatures` | Every feature, and who it is on for |
| `PUT` | `/api/v1/features/{name}` | `features:UpdateFeature` | Set who a feature is on for; `{}` turns it off |
| `GET` | `/api/v1/features/enabled` | `features:ListEnabledFeatures`: anyone | The names of the features that are on for the caller |
| `GET` | `/api/v1/jobs/dead?kind&limit&after&before` | `jobs:ListDeadJobs`, then `jobs:ListDeadJobs` and `jobs:GetDeadJob` with each kind on the page | A page of the jobs that died, newest first: all, or those of one kind; 403 if it holds a kind the caller may not read |
| `GET` | `/api/v1/jobs/dead/{id}` | `jobs:GetDeadJob` | Get one: its payload, tries and last error |
| `POST` | `/api/v1/jobs/dead/{id}/retry` | `jobs:RetryDeadJob` | Queue it again, with all its tries ahead of it (202) |
| `DELETE` | `/api/v1/jobs/dead/{id}` | `jobs:DeleteDeadJob` | Forget it without running it (204) |
| `GET` | `/api/openapi.json` | anyone, with `APP_OPENAPI=true` | The OpenAPI 3.1 document of every route under `/api/v1`, generated from the handlers and the wire types, as `server/openapi.json` holds it ([ADR 0078](adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)). Unset, 404 |
| `POST` | `/graphql` | as above, per field | GraphQL queries and mutations |
| `GET` | `/graphql` | anyone, only with `APP_GRAPHIQL=true`; otherwise 405 | GraphiQL, from scripts pinned by their hashes, under a Content Security Policy |
| `GET` | `/health/live` | anyone | Liveness: the process is up |
| `GET` | `/health/ready` | anyone | Readiness: every database answers, writers and readers; 503 once the server is stopping |

Token responses (sign-up, sign-in, refresh, the token endpoint) and new client secrets carry `Cache-Control: no-store` over REST, and every `/graphql` answer does too.

Past their limits, sign-up, sign-in, resend-verification and request-password-reset answer HTTP 429 `identity.too_many_attempts` with `Retry-After`, and the token endpoint HTTP 429 `temporarily_unavailable` in OAuth's form. The matching GraphQL mutations answer HTTP 200 with a `TOO_MANY_REQUESTS` error that carries `retryAfter` ([Who is calling](#who-is-calling)). Once `APP_RATE_LIMIT_*` set a limit on requests, every route but the probes answers HTTP 429 past it: `request.too_many_requests` in problem details, `/graphql` a `TOO_MANY_REQUESTS` error with `retryAfter`, and the token endpoint `temporarily_unavailable`, each with `Retry-After`, `RateLimit-Policy` and `RateLimit` ([ADR 0084](adr/0084-limit-requests-to-every-route.md)).

### Lists

A list that grows with use comes a page at a time, newest first, paged by keyset ([ADR 0018](adr/0018-keyset-pagination.md)). A page starts next to an item that a cursor names, never at an offset, so rows added or removed elsewhere do not move it. A deep page reads as few rows as the first.

- **REST** takes `limit` (20 by default, at most 100) and a cursor that a page gave: `after` for the next page, of older items, or `before` for the previous one, of newer items. The body holds the items and the cursors of the pages on either side, `null` at either end of the list. A page read from a cursor gives the cursor back the way it came without looking: if the items there were deleted since, it leads to an empty page:

  ```json
  { "items": [{ "id": "…", "totalCents": 4200 }], "nextCursor": "AQEAAAGb…", "previousCursor": null }
  ```

- **GraphQL** returns a Relay connection: `first` and `after`, or `last` and `before`:

  ```graphql
  { orders(first: 20, after: "AQEAAAGb…") { nodes { id } pageInfo { hasNextPage endCursor } } }
  ```

- **Errors.** A cursor that cannot be read fails with `page.invalid_cursor`, as do a cursor of another list's order and `after` and `before` sent together. Whether a page gave it is not checked: it is only a position. A limit that is not a whole number from 1 to 100 fails with `page.invalid_limit`. Both are 422 over REST and `BAD_USER_INPUT` in GraphQL.
- **Cursors are opaque.** Clients send back what they were given. A cursor is not a secret: it holds where its item is in the list, which the page shows anyway.
- **What is not paged.** There are no page numbers and no total counts. Policies, roles, groups and feature flags come whole, as admins write them and they stay small. A group's members, service accounts and the records of changes come a page at a time, and a service account's client secrets whole, since at most two work.

Middleware, outermost first: a request ID (`x-request-id`, generated when absent and echoed in the response), a span per request, named after its route, that continues the caller's trace, carries the request ID and is measured ([Telemetry](#telemetry)), CORS when `APP_CORS_ALLOWED_ORIGINS` lists origins (it answers browsers' preflight requests itself, so they need no token), what opens a caller's window once they may have written ([above](#databases-and-caches-per-module)), so that a slow cache never turns the answer to a saved write into a timeout's, a timeout (`APP_REQUEST_TIMEOUT_SECS`, answered with a 503 problem, `request.timeout`), and the resolution of the caller from the access token (`server/src/auth.rs`).

`POST /graphql` reads a JSON body of up to 64 KiB, as every route but uploads does (`MAX_BODY_BYTES`), holding one operation or a batch of up to 10 (`MAX_BATCH` in `server/src/graphql.rs`). It measures each query before async-graphql checks it, since some of those checks take far longer than a query is long: they repeat a fragment at each place it is spread, copy a variable at each place it is used, and compare the arguments of fields that share a name in pairs, and async-graphql's parser and checks go a call deeper for each level a query nests. Across a batch, a request holds up to 10,000 fields, fragments, arguments, directives and values, counting a fragment at each place it is spread and a variable at each place it is used (`MAX_QUERY_SIZE`); nests braces, brackets and parentheses up to 64 deep, and selections too once its fragments are expanded, with no fragment spread inside itself (`MAX_NESTING`); holds names and numbers of up to 1,024 bytes (`MAX_NAME_BYTES`); holds up to 100 conflicts between fields that share a name in a selection set, counted as async-graphql's check counts them, since it reports each in an error that repeats the fields' names (`MAX_CONFLICTS`); and asks for up to 50 fields of `Query` and `Mutation`, each alias counted, since each runs a use case (`MAX_ROOT_FIELDS`). It also refuses a block string that a query opens and never closes, as GraphQL's grammar does: async-graphql's parser would read it as other strings, and nest what follows. Past a limit, or when the body is not a GraphQL request, it answers with a problem response, as REST does: 413 `request.too_large`, `graphql.batch_too_long`, `graphql.query_too_large` or `graphql.too_many_fields`, or 422 `request.invalid_body`. The schema then limits each operation's depth (10) and complexity (1000). Fields that hash or check a password, or send an email, are guarded with `web::Costly`, and so is `signOutOtherSessions`, which lists each of the user's other sessions as revoked: the operations of one request share a single such call, so aliases and batches cannot multiply sign-in attempts or emails past a rate limit that counts requests. Of those fields, `signUp`, `signIn`, `resendEmailVerification` and `requestPasswordReset` also count against the limits on attempts, as over REST; `resetPassword` and `signOutOtherSessions` do not, since their tokens cannot be guessed ([ADR 0038](adr/0038-limit-attempts.md)). The schema's SDL is committed as `server/schema.graphql`. A test fails when the code and the file disagree, so every API change is visible in review.

## Configuration

Environment variables, read once at startup by `platform::config` (a `.env` file is loaded in development):

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_URL` | required | The central database: a Postgres connection string |
| `DATABASE_READ_URL` | unset | A replica of it, for reads that may lag behind |
| `DATABASE_READ_YOUR_WRITES_SECS` | `5` | For how many seconds after a signed-in caller's request that may have written their reads go to the writers, so that their next list shows what they wrote; other callers' reads still go to the replicas. Longer than the replicas lag; `0` turns it off. Without a replica it changes nothing. With more than one instance, set `CACHE_URL`, which keeps the windows for them all ([above](#databases-and-caches-per-module)) |
| `DATABASE_MAX_CONNECTIONS` | `10` | The size of each pool, at least 1: one per distinct database URL. Postgres must take [the sum over every process](guides/run-the-image.md#4-count-the-databases-connections). An instance that runs the workers sends at most a quarter as many emails at once, or a quarter of `JOBS_CONCURRENCY` if that is fewer, and one at least ([Notifications](#notifications)) |
| `DATABASE_RUN_MIGRATIONS` | `true` | Apply pending migrations at startup |
| `APP_HOST` | `127.0.0.1` | Bind address (the Docker image uses `0.0.0.0`) |
| `APP_PORT` | `8080` | Bind port |
| `APP_REQUEST_TIMEOUT_SECS` | `30` | Per-request timeout. A request that takes longer gets a 503 problem, `request.timeout`; what it wrote before then stays written. The erasure of a deleted user's data runs again once it, or the longest job timeout, and a minute have passed: give every instance the same value ([Erasing a user](#erasing-a-user)) |
| `APP_HEADER_READ_TIMEOUT_SECS` | `30` | How long `bento serve` waits for a connection to send a request's headers in full before it closes it, so a slow or silent connection cannot be held open ([ADR 0098](adr/0098-time-out-and-cap-connections-when-serving.md)). It also bounds how long a kept-alive connection may sit idle (the server serves HTTP/1 only). `0` turns it off (not advised facing the internet) |
| `APP_MAX_CONNECTIONS` | `1024` | The most connections `bento serve` serves at once; once that many run, no more are accepted until one ends, so a flood of slow or idle connections cannot exhaust the process. Raise it facing the internet without a proxy that caps connections |
| `APP_SHUTDOWN_DELAY_SECS` | `0` (the Docker image uses `5`) | How long `bento serve` goes on serving once told to stop, while `/health/ready` answers 503, before it stops accepting connections. A load balancer that checks instances itself needs at least its interval times its unhealthy threshold. A grace period covers this, then `APP_REQUEST_TIMEOUT_SECS` |
| `APP_WEB_URL` | `http://localhost:3000` | The web app that links in emails point to (`/verify-email?token=…`, `/reset-password?token=…`). Use `https` off this machine: each command but `migrate`, `migrations` and `routes` warns of an `http` one, whose links put their tokens on the network in clear when they are opened |
| `APP_CORS_ALLOWED_ORIGINS` | unset | The web apps on other origins that may call the API from a browser, separated by commas, each written as browsers send it in `Origin`: `https://app.example.com,http://localhost:3000`, a scheme, a host, and a port only if it is not the scheme's, in lowercase, with no path or trailing slash. The server does not start with `*`, or with an entry that is not written so, as it would match no browser. Those origins, and no other, get CORS headers: preflights are answered before the token is read, and browsers may keep the answer an hour; requests may carry `Authorization`, `Content-Type`, `X-Request-Id` and the trace headers; responses show `WWW-Authenticate`, `X-Request-Id`, `Content-Disposition`, `Retry-After`, `RateLimit-Policy` and `RateLimit`. Credentials are not allowed, as the API reads no cookie: a web app sends its token in `Authorization`. Unset, there is no CORS, and browsers refuse such calls. CORS limits what browsers let a web app read, not who may call the API: policies decide that |
| `APP_GRAPHIQL` | `false` (`.env.example` sets `true`) | Whether `GET /graphql` serves GraphiQL, the GraphQL IDE that runs in a browser. Its page loads React 18.3.1 and GraphiQL 4.1.2 from unpkg.com by exact version, each with the `integrity` hash of its file, under a Content Security Policy that runs only those scripts and the page's own, and sends requests only to the API ([ADR 0076](adr/0076-leave-graphiql-and-introspection-off-unless-set-and-pin-graphiqls-scripts.md)). GraphiQL reads the schema by introspection, for its Docs and completion, with a query of its page's own, 10 fields deep, as deep as any operation may go: its own, graphql-js's, is 15 deep, and is refused. `bento serve` does not start with `true` here unless `APP_GRAPHQL_INTROSPECTION` is `true` too, and names both; the other commands run. Unset, `GET /graphql` answers 405, `Allow: POST`. `true` or `false`, nothing else |
| `APP_GRAPHQL_INTROSPECTION` | `false` (`.env.example` sets `true`) | Whether GraphQL answers introspection, `__schema` and `__type`, and suggests names in the error of a field or an argument that a type lacks. Unset, those answer `null`, and the errors suggest nothing, so callers cannot read the schema from the API: clients that generate code read [`server/schema.graphql`](../server/schema.graphql), which is the same either way. `true` or `false`, nothing else |
| `APP_OPENAPI` | `false` (`.env.example` sets `true`) | Whether `GET /api/openapi.json` serves the REST API's OpenAPI document, byte for byte `server/openapi.json`. Unset, that path answers 404 `request.unknown_route`, as one that no route has, and clients read the committed file ([ADR 0078](adr/0078-describe-the-rest-api-with-a-generated-openapi-document.md)) |
| `APP_CLIENT_IP_HEADER` | unset | Behind a reverse proxy, the header it puts the client's address in (`X-Forwarded-For`); the rightmost address is used, with or without a port (`203.0.113.7:51234`, `[2001:db8::1]:51234`). When it holds no address, `request:SourceIp` is unset and a WARN says so; when a request lacks the header, it is unset with no WARN. Either way the limits per address skip that request, and sign-up and token requests, which have no other limit, are not counted at all ([ADR 0038](adr/0038-limit-attempts.md)), nor is it counted against the limits on requests, if it is anonymous ([ADR 0084](adr/0084-limit-requests-to-every-route.md)): with a limit per address on, a WARN says so, once every 5 s at most, whether the header is missing or holds no address. Unset, the caller is the TCP peer. Policies test it as `request:SourceIp`, and the limits on attempts and on requests count by it: unset behind a proxy, every caller shares the proxy's address and its limits. Set it only when the server can be reached through that proxy alone, and the proxy always sets or appends the header: the server does not check who sent it. One proxy only: behind a chain of two that each append, the rightmost address is the first proxy's, and every client would share it. Have the outer proxy set the header and the inner one pass it on, or the inner one replace it |
| `APP_RATE_LIMIT_PER_PRINCIPAL`, `APP_RATE_LIMIT_PER_ADDRESS` | `0`, `0` (off) | How many requests to every route but the probes, REST and `POST /graphql` alike, one signed-in user or service account may make in a window, and anonymous callers from one address (an IPv4 address, or an IPv6 /64). `0` turns a limit off, and both are off by default. Set them when no gateway or proxy in front limits requests, and behind a proxy set `APP_CLIENT_IP_HEADER` too, or every anonymous caller shares the proxy's address and its count. With more than one instance, set `CACHE_URL` or `IDENTITY_CACHE_URL`, or each instance counts its own, as it always does behind an identity provider. Past a limit, HTTP 429 `request.too_many_requests` with `Retry-After`, `RateLimit-Policy` and `RateLimit` ([ADR 0084](adr/0084-limit-requests-to-every-route.md)). A route may count apart, against limits of its own, in `route_limits()` in `server/src/app.rs` |
| `APP_RATE_LIMIT_WINDOW_SECS` | `60` | How long those limits count, from a caller's first request in a window: 1 to 86400, or the server does not start |
| `AUTH_PROVIDER` | `builtin` | Who keeps the accounts: `builtin`, this server, with passwords and its own tokens; or `oidc`, an identity provider, whose tokens clients send ([guide](guides/use-an-identity-provider.md)) |
| `AUTH_JWT_SECRET` | required for `builtin`, by every command but `migrate`, `migrations` and `routes` | Signs access tokens, and names itself in their `kid`: at least 32 bytes, secret, the same on every instance (`openssl rand -base64 48`). The example once published in `.env.example` is refused. To replace it without signing anyone out, list the old one in `AUTH_JWT_PREVIOUS_SECRETS` ([guide](guides/new-project.md#rotate-auth_jwt_secret)) |
| `AUTH_JWT_PREVIOUS_SECRETS` | unset | The secrets that `AUTH_JWT_SECRET` replaced, separated by commas: they sign no more, but an access token that one of them signed is read until it expires. Each is held to `AUTH_JWT_SECRET`'s rules, and none may be it, or the server does not start. List the old secret for one access-token lifetime after a routine rotation, and nothing after a leak, or when someone who knew it leaves: whoever knows a listed secret can sign a token for any user, so each start logs a WARN while there is one ([ADR 0085](adr/0085-rotate-the-jwt-secret-without-signing-anyone-out.md)) |
| `AUTH_JWT_ISSUER` | `bento` | The `iss` claim of access tokens |
| `AUTH_ACCESS_TOKEN_TTL_SECS` | `900` | Access-token lifetime, at most `3600`, which is how long a revocation is kept ([ADR 0026](adr/0026-revoke-access-tokens.md)) |
| `AUTH_REFRESH_TOKEN_TTL_SECS` | `2592000` | How long a session lasts unused (30 days); at most 315360000, ten years, or the server does not start |
| `AUTH_TOKEN_RETENTION_DAYS` | `30` | How long a refresh token or an email link's token is kept once it expired, and a client secret once it expired or was revoked, in days from 1 to 3650. A reused refresh token, or a sign-out with an old one, ends its session only until then ([Data](#data)) |
| `AUTH_LIMIT_WINDOW_SECS` | `900` | How long the limits on attempts count, from a key's first attempt (15 minutes): 1 to 86400, or the server does not start. Past a limit, the caller is refused until the window ends: HTTP 429 over REST and at the token endpoint, a `TOO_MANY_REQUESTS` error in an HTTP 200 over GraphQL ([ADR 0038](adr/0038-limit-attempts.md)) |
| `AUTH_LIMIT_SIGN_IN_PER_ADDRESS`, `AUTH_LIMIT_SIGN_IN_PER_EMAIL` | `50`, `10` | Sign-ins in a window from one address (an IPv4 address, or an IPv6 /64), and at one email from anywhere, whether or not an account has it. In every `AUTH_LIMIT_*` count, `0` turns that limit off |
| `AUTH_LIMIT_SIGN_UP_PER_ADDRESS` | `20` | Sign-ups in a window from one address |
| `AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS`, `AUTH_LIMIT_PASSWORD_RESET_PER_EMAIL` | `10`, `3` | Password-reset links asked for in a window from one address, and for one email |
| `AUTH_LIMIT_VERIFICATION_PER_ADDRESS`, `AUTH_LIMIT_VERIFICATION_PER_USER` | `10`, `3` | New verification links asked for in a window from one address, and by one user |
| `AUTH_LIMIT_TOKEN_PER_ADDRESS` | `300` | Token requests at `POST /api/v1/auth/token` in a window from one address |
| `AUTH_ATTEMPTS_KEY` | unset | What the limits on attempts, and those on requests, key their counts by, with HMAC: secret, the same on every instance, at least 32 bytes, and not the example once published in `.env.example`, or the server does not start. Unset, the counts are keyed by `AUTH_JWT_SECRET`, and a new one starts every count again; given `AUTH_JWT_SECRET`'s value, it keeps the counts there are, and through every rotation after, on a cache server; in memory, any restart starts them again ([ADR 0085](adr/0085-rotate-the-jwt-secret-without-signing-anyone-out.md)) |
| `AUTH_OIDC_ISSUER` | required for `oidc` | The identity provider, exactly as its tokens' `iss` says. Its discovery document is `<issuer>/.well-known/openid-configuration` |
| `AUTH_OIDC_AUDIENCE` | required for `oidc` | This API, as the provider knows it: what a token's audience must hold |
| `AUTH_OIDC_AUDIENCE_CLAIM`, `AUTH_OIDC_SUBJECT_CLAIM`, `AUTH_OIDC_EMAIL_CLAIM`, `AUTH_OIDC_EMAIL_VERIFIED_CLAIM`, `AUTH_OIDC_NAME_CLAIM` | `aud`, `sub`, `email`, `email_verified`, `name` | The claims of the provider's tokens that hold the audience, the user, their email address, whether it is verified, and their name: `client_id` for Cognito's access tokens, `oid` for Entra ID, `uid` for Okta |
| `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED` | `false` | A new user's token must say that their address is confirmed, or it is refused (`identity.email_unverified`). `true` says the provider confirms every address it sends, so a token without the claim counts as confirmed; one that says `false` is still refused. Set it only when the provider's documentation says so ([guide](guides/use-an-identity-provider.md#users-and-their-identities)) |
| `AUTH_OIDC_JWKS_URL` | from discovery | Where the provider's keys are, for a provider without a discovery document |
| `SEED_PASSWORD` | unset | The password of each account that `bento seed` makes in an empty database, an admin's among them: 12 to 128 characters. Only `seed` reads it, and does not run without it. Set it for development alone |
| `MAIL_TRANSPORT` | `smtp` | How email leaves: `smtp`; a provider's API, `ses` (Amazon SES), `mailgun`, `mailchimp` (Mailchimp Transactional), `sendgrid`, `postmark` or `resend`; or `log`, to log each email's recipient and subject instead of sending it ([guide](guides/send-email.md)) |
| `MAIL_SMTP_URL` | `smtp://localhost:1025` | The SMTP server (Mailpit in development); `smtps://user:password@host:465` for a provider. With a password, to a server off this machine, it must use TLS, `smtps://` or `smtp://` with `?tls=required`, or no command starts: plain `smtp://`, and `?tls=opportunistic`, which goes on in clear when STARTTLS is not offered, would send the password and every email in clear ([guide](guides/send-email.md#smtp-relays)) |
| `MAIL_API_KEY` | required for `mailgun`, `mailchimp`, `sendgrid`, `postmark` and `resend` | The provider's API key, or Postmark's server token. Not for `ses`, which signs with the AWS SDK's credentials |
| `MAIL_API_URL` | the provider's | Where its API is, if not at the usual address: another region, such as `https://api.eu.mailgun.net` |
| `MAIL_MAILGUN_DOMAIN` | required for `mailgun` | The sending domain set up at Mailgun |
| `MAIL_POSTMARK_STREAM` | `outbound` | Postmark's message stream |
| `MAIL_SES_REGION` | `AWS_REGION`, as the AWS SDK reads it | The region SES sends from, for `ses`. `work`, and `serve` while it runs the workers, do not start without one |
| `MAIL_SES_CONFIGURATION_SET` | unset | The configuration set SES sends each email with, for `ses`. Unset, SES uses the identity's default set, if it has one |
| `AWS_ENDPOINT_URL_SESV2` | unset (AWS) | A service other than AWS that speaks SES's API v2, such as an emulator |
| `MAIL_FROM` | `no-reply@example.com` | The sender, such as `Shop <no-reply@shop.example>`, on a domain the provider has verified |
| `MAIL_RETENTION_DAYS` | `30` | How long an email is kept, with its address, once it was sent or given up on, in days from 1 to 3650 |
| `FILES_STORAGE` | `local` | Where file contents are kept: `local` (a directory) or `s3` |
| `FILES_LOCAL_DIR` | `data/files` | The directory, for `local`. `serve` and `work` create it at startup if it is missing, and do not start unless they can write in it; the other commands neither create it nor write in it (the Docker image uses `/data/files`: mount a volume there). With more than one instance, it must be shared |
| `FILES_S3_BUCKET` | required for `s3` | The bucket |
| `FILES_S3_PREFIX` | empty | Put in front of every key, such as `uploads/` |
| `FILES_S3_ENDPOINT` | unset (AWS) | A service other than AWS that speaks the S3 API: `http://localhost:9090` for the S3Mock of `docker-compose.yml`, or MinIO, Garage, R2 |
| `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, `AWS_REGION` | unset | Credentials and region for `s3`, `sqs` and `ses`, read as the AWS SDKs read them. Unset on AWS, the instance, task or pod role is used |
| `FILES_MAX_BYTES` | `10485760` | The largest upload, in bytes (10 MiB). Uploads are held in memory while they are stored. At most 2147483647, 2 GiB less one byte, or the server does not start: GraphQL sends a file's `sizeBytes` as an `Int`, which holds 32 bits |
| `APP_RUN_WORKERS` | `true` | Whether `bento serve` also runs the background workers: the jobs, which send the emails too, and the sweep of old rows. `false` where `bento work` runs them apart |
| `JOBS_CONCURRENCY` | `8` | How many jobs each instance runs at once. From 4 on, emails take a quarter of these slots at most ([Notifications](#notifications)) |
| `APP_HEALTH_PORT` | unset | The port (1–65535), on `APP_HOST`, where `bento work` answers `/health/live` and `/health/ready`, and nothing else. Unset, it listens on nothing. `bento serve` answers its probes on `APP_PORT`, and ignores it |
| `JOBS_QUEUE` | `postgres` | Where jobs wait for a worker: `postgres`, the jobs module's database, `sqs` or `rabbitmq` ([guide](guides/run-work-in-the-background.md#choosing-the-queue)). Dead jobs stay in Postgres |
| `JOBS_SQS_QUEUE_URL` | required for `sqs` | The URL of an SQS standard queue (FIFO queues cannot delay one message): `http://localhost:9324/000000000000/bento-jobs` for the ElasticMQ of `docker-compose.yml` |
| `AWS_ENDPOINT_URL_SQS` | unset (AWS) | A service other than AWS that speaks the SQS API: `http://localhost:9324` for ElasticMQ, or LocalStack |
| `JOBS_RABBITMQ_URL` | required for `rabbitmq` | The broker, `amqp://` or `amqps://`, whose path is the virtual host: `amqp://bento:bento@localhost:5672` for the RabbitMQ of `docker-compose.yml`. It usually holds a password, so it is never logged. With a password, to a broker off this machine, it must be `amqps://`, or no command starts |
| `JOBS_RABBITMQ_QUEUE` | `bento-jobs` | The quorum queue that jobs wait in, which `serve` and `work` declare as they start if it does not exist |
| `JOBS_DEAD_RETENTION_DAYS` | `90` | How long a dead job waits for an admin to retry or delete it before it is deleted, in days from 1 to 3650; an erasure's waits however long it takes |
| `CACHE_URL` | unset (memory) | The central cache server: `redis://host:6379/0`, or `rediss://` for TLS, which any server reached over a network should use, since `redis://` sends its password and entries in clear. Each command but `migrate`, `migrations` and `routes` warns of each cache URL, this one or those below, that is `redis://` or `valkey://` with a password, to a server off this machine, and starts: the client trusts only public certificate authorities, so a server with a private authority's certificate cannot use TLS. It also keeps the list of revoked access tokens and the counts of attempts and of requests, unless `IDENTITY_CACHE_URL` names another: required with more than one instance, and best set to `maxmemory-policy noeviction`. It runs without cluster mode, as each module's own does: Redis or Valkey, with or without replicas, or an ElastiCache node-based cluster with cluster mode disabled, but not MemoryDB, ElastiCache Serverless or ElastiCache with cluster mode enabled ([above](#databases-and-caches-per-module), [ADR 0104](adr/0104-run-every-modules-cache-server-without-cluster-mode.md)). The identity module's, this one or `IDENTITY_CACHE_URL`'s, must, or its requests fail ([ADR 0038](adr/0038-limit-attempts.md)) |
| `CACHE_READ_URL` | unset | A replica of it, to read from |
| `<MODULE>_DATABASE_URL`, `<MODULE>_DATABASE_READ_URL`, `<MODULE>_CACHE_URL`, `<MODULE>_CACHE_READ_URL` | unset | A module's own database, replica, cache and cache replica, for it alone: `FILES_DATABASE_URL` ([above](#databases-and-caches-per-module)) |
| `RUST_LOG` | `info,sqlx::postgres::notice=warn` | Log filter (`EnvFilter` syntax). Whatever it says, the AWS SDK's crates log nothing past `DEBUG` ([ADR 0050](adr/0050-hold-the-aws-sdk-at-debug.md)), and OpenTelemetry's SDK does not log a caller's `baggage` header that it cannot read |
| `LOG_FORMAT` | `pretty` | `pretty` or `json` (the Docker image uses `json`) |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | unset | Where to send traces, metrics and logs over OTLP/HTTP: a collector or a backend. Unset, nothing is exported ([guide](guides/observability.md)) |
| `OTEL_EXPORTER_OTLP_HEADERS` | none | The backend's key, as `name=value` pairs. Never shown in the logs |
| `OTEL_SERVICE_NAME`, `OTEL_RESOURCE_ATTRIBUTES` | `bento`, none | The service's name, and more about it, such as `deployment.environment.name=production` |
| `OTEL_TRACES_EXPORTER`, `OTEL_METRICS_EXPORTER`, `OTEL_LOGS_EXPORTER` | `otlp` once an endpoint is set | `none` turns a signal off. The other `OTEL_*` variables are OpenTelemetry's standard ones ([guide](guides/observability.md#settings)) |
| `SENTRY_DSN` | unset | The Sentry project that errors and panics go to. Secret |
| `SENTRY_ENVIRONMENT`, `SENTRY_RELEASE` | `production`, `bento@<version>`, or `bento@<version>+<commit>` from a build that names its commit | How Sentry labels them |

## Not included (yet)

These are deliberate gaps, each a good first decision record and pull request:

- Limits on a GraphQL field of its own, by its cost, and per tenant or plan: the limits on requests count a route, `POST /graphql` whole, by caller or address ([ADR 0084](adr/0084-limit-requests-to-every-route.md)). They count a request once its caller is known, so they do not limit what finding the caller costs: a Redis command, or behind an identity provider a look at the database. Nor do they bound how many requests a client has in flight. A body is at most 64 KiB, and the memory it takes to parse grows with it, up to about 110 times its size for a GraphQL list, so a proxy that bounds each client's requests in flight bounds that memory too.
- Passwords and an identity provider together, or more than one provider (one or the other today), copying profile changes from a provider, reading its roles and groups, multi-factor authentication or passkeys without one, account lockout, and changing an email address.
- Around single sign-on: having it without an identity provider, with this server as an OpenID Connect client or a SAML service provider; tokens of more than one issuer, such as behind Entra ID's `common` and `organizations` endpoints; companies as tenants, each with its data kept apart; a company's directory making and removing users here, over SCIM; signing someone out everywhere at once, as with OpenID Connect's Back-Channel Logout; and a limit here on how long a provider's token may last ([guide](guides/use-an-identity-provider.md#single-sign-on-sso)).
- Service accounts that sign in without a shared secret, with `private_key_jwt`, mutual TLS or workload identity federation; and behind an identity provider, its machine-to-machine tokens as principals.
- SMS and push notifications (the channel and sender ports are ready for them), email templates in HTML, and bounces that providers report after sending, through their webhooks.
- Around erasing a user: users deleting themselves, which needs a fresh sign-in or another confirmation first; exporting a user's data; erasing them at an identity provider, or by itself when the provider deletes them; and erasing what backups hold.
- Asynchronous integration events between modules.
- Operations that answer at once, with 202, while a job does the work, and keep its status and result for the caller to read.
- Tenants: one deployment serving many organizations, each with its data kept apart. Resource names keep a slot for a tenant, left empty ([ADR 0029](adr/0029-urn-resource-names.md)).
- Other brokers for jobs, such as Azure Service Bus or NATS JetStream: each is an adapter of `JobQueue` that passes its contract. Jobs that recur on a schedule, a job's progress, and cancelling a job in flight.
- Streaming uploads and downloads, and presigned S3 URLs: contents pass through the server and are held in memory, up to `FILES_MAX_BYTES`. A sweeper for contents that a failure left without a record.
- OTLP over gRPC (a collector translates), and continuous profiling.
- One builder of outbound HTTP clients, with timeouts and a span for each call, for adapters that keep a module's data in another service.
- Feature flags that target more than users (an organization, a region, a client version), rollouts on a schedule, and flags with values other than on and off.
- A memcached adapter for the cache port: it is one adapter and one line in the cache's contract. Pool sizes per module, metrics of how full each pool is, and cache invalidation between modules (it needs events).
- A retention period for the records of changes, which are kept for good ([ADR 0041](adr/0041-record-changes-to-who-may-do-what.md)).

## Left out by design

These are not gaps to fill: each runs against a rule or a decision that the rest of the template is built on, so none is planned. A project made from the template may decide otherwise: its own decision record then amends the ones that the line names.

- **Server-rendered pages.** The template is an API: REST and GraphQL serve the same use cases to every client ([ADR 0004](adr/0004-rest-and-graphql-share-use-cases.md)), and a web app is one of those clients, built apart. Pages would be a third adapter to keep in step with those two, with a template engine and, for signed-in users, cookie sessions. The only page that the server has is GraphiQL's.
- **Cookie sessions, and the CSRF checks that they need.** Every caller, be it a browser, a mobile app or another program, sends an access token in `Authorization` ([ADR 0008](adr/0008-identity-module.md), [ADR 0026](adr/0026-revoke-access-tokens.md)). A browser adds cookies to requests by itself, even to some that another site makes, but never that header, so no CSRF check is needed. The price is that a web app, or a backend of its own, has to keep the tokens.
- **MySQL, MariaDB and SQLite.** Each module keeps its tables in a PostgreSQL schema of its own, with adapters and migrations written for PostgreSQL ([ADR 0005](adr/0005-postgres-schema-per-module.md)). Another database would need a twin of every adapter and every migration, which each later change would have to keep in step.
- **An ORM.** A model that loads and saves itself brings I/O into the domain, and one that a route loads for its handler skips the use case, which asks the authorizer first ([rules 2, 7 and 13](../AGENTS.md#rules)). Adapters write SQL and map its rows with sqlx instead ([ADR 0005](adr/0005-postgres-schema-per-module.md)). An ORM inside an adapter, on its `Database`'s pools, would break none of those rules, so that stays open to a project.
- **Numbered pages, and totals.** A page number is an offset: rows added or removed before it shift it, and Postgres reads every row that it skips. A total counts every row that matches, on each request. So lists are read by keyset, from a cursor ([ADR 0018](adr/0018-keyset-pagination.md)). A list that stays small may still get a count, and offsets, from a port method of its own, as that record says.
