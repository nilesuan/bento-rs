# Conventions

How code is written here. [architecture.md](architecture.md) covers what goes where; this page covers style.

## Naming

| Thing | Convention | Example |
| --- | --- | --- |
| Module | what it manages, a noun | `users`, `orders`, `identity`, `notifications` |
| Crate | `<module>-<layer>` | `orders-application` |
| Use case | verb-noun struct with `new` and `execute`, in `verb_noun.rs` | `PlaceOrder` in `place_order.rs` |
| Use-case input / output | `<UseCase>Input` / `<Entity>View` | `PlaceOrderInput`, `OrderView` |
| Bundle of a module's use cases | `<Module>UseCases` | `UsersUseCases` |
| Storage port | `<Noun>Repository` | `OrderRepository` |
| Lookup port | a role noun from the module's own vocabulary | `CustomerDirectory` |
| Adapter | technology or source, then the port | `PgUserRepository`, `InMemoryUserRepository`, `CachedCustomerDirectory` |
| Bridge | the module it calls, then the port, in `server/src/bridges/<module whose port it is>.rs` | `UsersCustomerDirectory` in `bridges/orders.rs` |
| Wire type | `<Entity>Dto`, `<UseCase>Request` | `UserDto`, `PlaceOrderRequest` |
| GraphQL type name | set explicitly, without the `Dto` suffix | `#[graphql(name = "User")]` |
| Error code | `<module>.<snake_case>` | `orders.already_cancelled` |
| Action | `<module>:<VerbNoun>`, a constant in the module's `domain/src/authorization.rs` | `orders:CancelOrder` (`CANCEL_ORDER`) |
| Resource | `<module>:<type>/<id>`, built by a function in `authorization.rs` | `orders:order/<id>` (`order(id)`) |
| Condition key | `<module>:<PascalCase>`, a constant in `authorization.rs` | `orders:CustomerId` (`CUSTOMER_ID`) |
| Feature | `<module>:<PascalCase>`, a constant in the module's `domain/src/features.rs`; never reused | `orders:Reorder` (`REORDER`) |
| Built-in policy | `<Module><Purpose>`, PascalCase, unique across modules, a JSON file in `domain/policies/` | `OrdersSelfService`, `OrdersReadOnlyAccess` |
| Role | lower-case snake_case | `admin`, `support` |
| REST path | `/api/v1/<plural>`, `/{id}`, actions as `POST /{id}/<verb>` | `POST /api/v1/orders/{id}/cancel` |
| GraphQL field | camelCase; singular for one item, plural for lists; mutations start with a verb. Unique across modules. | `order`, `orders`, `placeOrder` |
| Test | a sentence about behaviour | `refuses_an_email_that_is_already_taken` |

## Domain modelling

- Make invalid states unrepresentable. Fields are private; values are created by constructors that validate (`Email::parse`, `Order::place`). `restore` exists only for repository adapters rebuilding stored data.
- Give anything with rules a value object (`Email`, `UserName`).
- Identifiers are newtypes over UUIDv7 (`UserId::generate()`), so they sort by creation time.
- Time comes from the injected `Clock`; never call `Utc::now()` in domain or application code.
- Money is an integer number of cents (`i64`).
- State changes are methods that enforce their rules and return a domain error when they don't hold (`Order::cancel`).

## Authorization

- A use case that reads or changes data takes `actor: &Actor` as its first argument and asks its `Authorizer` before anything else but a feature check. Transports never decide; they pass `CurrentActor` or `graphql_actor(ctx)` along.
- Ask about the most specific resource you know: `GET_ORDER.on(order(id))`, not `ALL_ORDERS`, so that policies can name one resource. Add the facts a policy may test with `.with(KEY, value)`; for an entity, give the module a helper that builds the whole request (`on_order(GET_ORDER, &order)`).
- For data that belongs to someone, use `authorize_or_hide(actor, &request, NotFound)`: callers who may not see it get the resource's 404, so they cannot tell it exists. When someone may see a resource but not change it, a 403 is fine.
- Take the acting user from the actor (`actor.require_user()?`), never from the request body. A `customerId` in a body would let anyone act for anyone.
- Who may do what belongs in policies, not in code: no `if actor is admin`. Ownership is a condition (`"orders:CustomerId": "${principal:Id}"`) in a built-in policy attached to `authenticated`.
- Declare every action, resource type and condition key in `MODULE_ACCESS`; the access module refuses policies that name anything else.
- Built-in policies are JSON files in `domain/policies/`, registered in `MODULE_ACCESS` with the roles they are attached to (`attach_to`). Changing the file changes the policy at the next startup.
- Calls between modules, through bridges, carry no actor. The module that the caller called decides.
- `Actor::system()` is for the command line and background jobs only. It is allowed everything.

## Feature flags

- A use case behind a feature asks first, `self.features.require(actor, REORDER).await?`, so that a caller it is off for learns nothing else. Transports and adapters never check a feature.
- Describe what turning the feature on changes: the description is what an admin reads before deciding.
- Leave the code for off as it was until the feature is removed, so that turning it off gives users back what they had.
- A feature says whether something is released, never who may use it: that is a policy.

## Errors

- **Domain**: one `thiserror` enum per module (`UserError`). Its `From<UserError> for AppError` impl is the single place that assigns kinds and stable codes.
- **Application**: return `Result<_, AppError>` and use `?`; domain errors convert automatically.
- **Infrastructure**: map known database errors to domain errors (a unique violation becomes `UserError::EmailTaken`) and anything unexpected to `AppError::internal(err)`.
- **API**: REST handlers return `ApiResult<_>` and use `?`. GraphQL resolvers use `.map_err(graphql_error)`. A GraphQL lookup that finds nothing returns `null`, not an error.
- **Binary**: `anyhow` is used only in `server/src/main.rs`, for startup failures.
- `Display` of an `AppError` is safe to show a client; its `Debug` (with the source) is for logs.

## Async and traits

- Ports are `#[async_trait]` traits with `Send + Sync` supertraits, held as `Arc<dyn Port>`. Native `async fn` in traits is not usable through `dyn` yet.
- Don't hold a lock across an `.await`.
- Use cases don't spawn tasks or sleep; that would pull tokio into the application layer.

## Logging

- Use `tracing` with structured fields: `tracing::info!(order_id = %id, "order placed")`. What it records goes to stdout, OpenTelemetry and Sentry, as the configuration says ([guide](guides/observability.md)). Never name a backend in code.
- Time work worth seeing in a trace with a span: `#[tracing::instrument(skip_all, fields(order_id = %id))]`. Name it after what it does, and put ids in fields.
- Internal errors are logged once, at the edge, by `shared/web`. Don't log and rethrow. Work outside a request, such as a worker's, logs its own at `ERROR`, with the error as a value, so that error trackers keep its type and causes: `tracing::error!(error = &err as &dyn std::error::Error, "…")`.
- Metrics use OpenTelemetry's API, in adapters and `server` only. Their attributes take few values, such as an outcome or a route: never an id, an email address or a path.
- Never log secrets or personal data. Types that hold one write their own `Debug` that redacts it: `DatabaseConfig`, `BuiltinAuthConfig`, `SentryConfig`, `MailTransport`, `MailApiConfig`, `EmailApiSettings`, `Password`, `SecretToken`, `SignInInput`. So do the types that hold an email, whose body may carry a link that verifies an address or resets a password: `EmailMessage`, `QueueEmailInput`, `Email` and `OutgoingEmail` leave the body out. Wire types that carry a password or token do not derive `Debug` at all.

## Dependencies

- Every external crate is declared once, in `[workspace.dependencies]` of the root `Cargo.toml`, with a full version. Members write `name.workspace = true`.
- Check the layer rules before adding one; frameworks stay out of the inner layers.
- Prefer few, well-maintained crates.

## Comments and documentation

- Doc comments (`///`) on public items say what something is for and why, not how the code works line by line.
- Doc comments on GraphQL resolvers and wire types become schema descriptions: write them for API consumers.
- Update the docs in the same pull request as the change they describe.

## Git

- [Conventional Commits](https://www.conventionalcommits.org/): `feat(orders): add refunds`, `fix(users): trim names`, `docs: …`, `refactor`, `test`, `chore`, `ci`. The scope is a module or crate.
- Branches are named `<type>/<short-description>`, for example `feat/order-refunds`.
- One concern per pull request; keep them small.
