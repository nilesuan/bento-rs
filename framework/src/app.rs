use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use files_api::FileLimits;
use identity_application::SessionId;
use kernel::AppError;
use opentelemetry::global;
use platform::{
    database::{ReadYourWrites, reading_from_writer},
    hosts::AllowedHost,
};
use tower::ServiceBuilder;
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
};

use web::{ApiError, CostlyCalls, CurrentActor, Who};

use crate::{
    AppSchema, Health, Modules,
    auth::{self, Auth, ClientIp},
    build_schema,
    busy::{self, Busy},
    graphiql,
    graphql::{holds_mutation, read_operations},
    hosts::refuse_other_hosts,
    large_answers::{LargeAnswers, hold_large_answers},
    observability::{self, HttpMetrics},
    openapi::{self, OPENAPI_PATH, openapi_json},
    rate_limits::{self, RequestLimits},
    read_your_writes::{self, Follows, GRAPHQL_PATH},
};

/// The largest body a route reads, in bytes, but uploads, which take up to
/// `FILES_MAX_BYTES`. A route reads and parses its body before the use case
/// checks who is calling, and parsing JSON or GraphQL can take up to 110
/// times a body's size in memory: with axum's own limit, 2 MB, three
/// requests at once could exhaust 512 MiB. The largest of Bento's own inputs,
/// a feature's rollout to 1,000 users, is about 40 KB. Raise it when one of
/// yours needs more.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Everything the HTTP layer needs.
pub struct App {
    pub modules: Modules,
    /// What `/health/live` and `/health/ready` answer. The process keeps a
    /// clone, to have readiness answer 503 once it begins to stop.
    pub health: Health,
    pub request_timeout: Duration,
    /// Where callers' addresses come from.
    pub client_ip: ClientIp,
    /// How large an upload may be, and how many run at once. `None` where the
    /// files module is off: its routes are then not there.
    pub files: Option<FileLimits>,
    /// The origins whose web apps may call the API from a browser
    /// (`APP_CORS_ALLOWED_ORIGINS`), exactly as browsers send them. Empty,
    /// CORS is off.
    pub cors_allowed_origins: Vec<HeaderValue>,
    /// The hosts that this server answers for (`APP_ALLOWED_HOSTS`): a
    /// request for another gets 421 `request.unknown_host`, but for the
    /// probes. Empty, it answers for any.
    pub allowed_hosts: Vec<AllowedHost>,
    /// Whether GraphQL is served at all (`APP_GRAPHQL`). Off, `/graphql`
    /// answers 404 `request.unknown_route`, as a path no route has, and the
    /// two below do nothing.
    pub graphql: bool,
    /// Whether `GET /graphql` serves GraphiQL (`APP_GRAPHIQL`). Off, it
    /// answers 405, and `Allow` names `POST` alone.
    pub graphiql: bool,
    /// Whether GraphQL answers introspection and suggests names in its
    /// errors (`APP_GRAPHQL_INTROSPECTION`): see [`build_schema`].
    pub introspection: bool,
    /// Whether `GET /api/openapi.json` serves the REST API's OpenAPI
    /// document (`APP_OPENAPI`). Off, it answers 404
    /// `request.unknown_route`, as a path no route has.
    pub openapi: bool,
    /// How many requests each caller may make to each route
    /// (`APP_RATE_LIMIT_*` and [`Bento::route_limits`]), and where they are
    /// counted. [`RequestLimits::off`] limits none.
    ///
    /// [`Bento::route_limits`]: crate::Bento::route_limits
    pub request_limits: RequestLimits,
    /// Where callers' windows of read-your-writes are kept
    /// (`DATABASE_READ_YOUR_WRITES_SECS`), from
    /// `platform::resources::Resources::read_your_writes`: for a window
    /// after a signed-in caller writes, their reads go to the writers.
    /// `None` where no module reads a replica, and for in-memory modules.
    pub read_your_writes: Option<ReadYourWrites>,
}

impl App {
    /// The whole HTTP surface:
    ///
    /// - the REST routes under `/api/v1/...` of every module that is on
    /// - `GET /oauth/authorize`, the page where a person lets an app into
    ///   their account, and `GET /.well-known/oauth-authorization-server`,
    ///   which leads apps to it ([`identity_api::oauth_router`]), only where
    ///   the settings let apps in (`AUTH_CONNECTED_APPS`)
    /// - `GET /api/openapi.json`, their OpenAPI document ([`openapi`]), to
    ///   anyone, only with `openapi` on
    /// - `POST /graphql` (queries and mutations) only with `graphql` on, and
    ///   `GET /graphql` (GraphiQL, [`graphiql::page`]) only with `graphiql`
    ///   on too
    /// - `GET /health/live` and `GET /health/ready` (probes)
    ///
    /// Every request is traced and measured (`observability.rs`), then goes
    /// through [`auth::resolve_actor`], which turns its access token and
    /// address into the caller that use cases check. A request to a route,
    /// but the probes, is then counted against the caller's limits on
    /// requests ([`rate_limits::limit_requests`]), and refused with 429
    /// past them, then goes through [`read_your_writes::follow_writes`],
    /// which sends a signed-in caller's reads to the writers just after
    /// they write. Once it is answered, or has run out of time,
    /// [`read_your_writes::open_windows`] has their next ones follow, if it
    /// may have written. With origins to allow,
    /// [`cors`] answers browsers' preflight requests before that, so they
    /// need no token. With hosts to answer for, [`refuse_other_hosts`]
    /// refuses a request for any other before all that, but a preflight
    /// and the probes. The body limit is [`MAX_BODY_BYTES`], or
    /// `files.max_bytes` on the upload route. The extractor rejects a
    /// body frame that would push the total over the limit with 413
    /// `request.too_large`.
    ///
    /// Problem details (`application/problem+json`) cover
    /// errors from use cases and extractors, and HTTP errors such as an
    /// unknown path (404 `request.unknown_route`), a method the route does
    /// not take (405 `request.method_not_allowed`, with `Allow`), and a
    /// request that runs out of time (503 `request.timeout`) or that the
    /// database is too busy for (503 `request.server_busy`,
    /// [`busy::tell_busy`]). The OAuth token endpoint's own errors keep
    /// OAuth's format.
    ///
    /// Around all of that comes what the project adds with
    /// [`Bento::router`](crate::Bento::router).
    ///
    /// Serve it with `into_make_service_with_connect_info::<SocketAddr>()`
    /// so that the peer's address is known.
    pub fn router(self) -> Router {
        let outermost = self.modules.outermost.clone();
        let busy = Busy::new(self.health.clone());
        let answers = LargeAnswers::default();
        let cors = cors(self.cors_allowed_origins);
        let hosts = (!self.allowed_hosts.is_empty()).then(|| {
            middleware::from_fn_with_state(Arc::from(self.allowed_hosts), refuse_other_hosts)
        });

        // The REST routes and their document, from the same routers.
        let (mut rest, document) =
            openapi::rest(&self.modules, self.files, self.request_timeout).split_for_parts();
        // Off, the path is one that no route has.
        if self.openapi {
            let document = Bytes::from(openapi_json(&openapi::finish(document)));
            rest = rest.route(
                OPENAPI_PATH,
                get(move || async move { openapi::serve(document) }),
            );
        }
        // Off, the same: nothing builds the schema.
        if self.graphql {
            let schema = build_schema(&self.modules, self.introspection);
            // Without GraphiQL, the route takes only POST, so `GET /graphql`
            // answers 405.
            let route = if self.graphiql {
                get(graphiql::page).post(graphql)
            } else {
                post(graphql)
            };
            rest = rest.route(GRAPHQL_PATH, route.with_state((schema, answers.clone())));
        }

        let router = rest
            .merge(identity_api::oauth_router(self.modules.identity.clone()))
            // Inside the limits on requests, so that a request past one
            // asks no cache about its caller's window, and opens none.
            .route_layer(middleware::from_fn(read_your_writes::follow_writes))
            // Inside the limits on requests, which so count these too.
            .route_layer(middleware::from_fn(auth::refuse_without_account))
            // Every route above, once its caller is known, and only those:
            // the probes, merged below, an unknown path and a method that a
            // route does not take are never counted.
            .route_layer(middleware::from_fn_with_state(
                Arc::new(self.request_limits),
                rate_limits::limit_requests,
            ))
            .merge(self.health.router())
            .fallback(unknown_route)
            // After every route: it applies to the routes there are.
            .method_not_allowed_fallback(method_not_allowed)
            // Every route, but the upload route, which sets its own limit
            // closer to its handler, where it applies instead.
            .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
            // Every answer that may be large, once its caller is known.
            .layer(middleware::from_fn_with_state(answers, hold_large_answers))
            .layer(middleware::from_fn_with_state(
                Auth {
                    authenticate: self.modules.identity.authenticate.clone(),
                    client_ip: self.client_ip,
                },
                auth::resolve_actor,
            ))
            .layer(
                ServiceBuilder::new()
                    .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
                    // Right after the id is set, so every response carries it, even a 503
                    // produced by the timeout below.
                    .layer(PropagateRequestIdLayer::x_request_id())
                    .layer(observability::trace())
                    // Outside the timeout, so that its 503s are measured too.
                    .layer(middleware::from_fn_with_state(
                        HttpMetrics::new(&global::meter(env!("CARGO_CRATE_NAME"))),
                        observability::observe,
                    ))
                    // Outside the timeout and the caller's resolution: a
                    // preflight needs neither, and every answer, a 503 or a
                    // refused token included, tells the browser it may read it.
                    .option_layer(cors)
                    // Inside CORS, so that a web app may read a refusal, and
                    // outside the rest, so that a request for another host
                    // has no token checked and asks no cache.
                    .option_layer(hosts)
                    // Outside the timeout, which a slow cache could otherwise
                    // use up once a write is saved, so that its caller got a
                    // 503 for it.
                    .layer(middleware::from_fn_with_state(
                        self.read_your_writes,
                        read_your_writes::open_windows,
                    ))
                    .layer(middleware::from_fn_with_state(
                        self.request_timeout,
                        time_out,
                    ))
                    // Around the caller's resolution too, which reads the
                    // database for each that is signed in.
                    .layer(middleware::from_fn_with_state(busy, busy::tell_busy)),
            );
        match outermost {
            Some(change) => change(router),
            None => router,
        }
    }
}

/// A path that no route has.
async fn unknown_route() -> ApiError {
    ApiError(AppError::not_found(
        "request.unknown_route",
        "no route has this path",
    ))
}

/// A route that does not take the request's method. axum adds the `Allow`
/// header, which lists the methods it does take.
async fn method_not_allowed() -> Response {
    web::problem(
        StatusCode::METHOD_NOT_ALLOWED,
        "request.method_not_allowed",
        "this route does not take this method: the Allow header lists those it takes",
    )
}

/// Stops a request that runs longer than `timeout` (`APP_REQUEST_TIMEOUT_SECS`)
/// with a 503. What it wrote before then stays written.
async fn time_out(State(timeout): State<Duration>, request: Request, next: Next) -> Response {
    match tokio::time::timeout(timeout, next.run(request)).await {
        Ok(response) => response,
        Err(_) => web::problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "request.timeout",
            &format!(
                "the request took longer than {} seconds, and was stopped; what it wrote \
                 before then may have been saved",
                timeout.as_secs_f64()
            ),
        ),
    }
}

/// The headers that a web app's requests may carry, besides those that
/// browsers allow everywhere: its access token, its JSON, its own request
/// ID, and the trace it continues (`OTEL_PROPAGATORS`).
const CORS_REQUEST_HEADERS: [HeaderName; 6] = [
    header::AUTHORIZATION,
    header::CONTENT_TYPE,
    HeaderName::from_static("x-request-id"),
    HeaderName::from_static("traceparent"),
    HeaderName::from_static("tracestate"),
    HeaderName::from_static("baggage"),
];

/// The headers of a response that a web app may read, besides those that
/// browsers show everywhere (`Content-Type`, `Cache-Control` and a few
/// others): why a token was refused, the request's ID, and a download's
/// file name, and how long to wait after a rate limit refusal, and which
/// limit refused it.
const CORS_RESPONSE_HEADERS: [HeaderName; 6] = [
    header::WWW_AUTHENTICATE,
    HeaderName::from_static("x-request-id"),
    header::CONTENT_DISPOSITION,
    header::RETRY_AFTER,
    HeaderName::from_static("ratelimit-policy"),
    HeaderName::from_static("ratelimit"),
];

/// CORS for web apps on `origins`, or `None` when there are none.
///
/// Each origin is named: never `*`. Nor are credentials allowed: the API
/// reads its caller from the `Authorization` header, which a web app sets
/// itself, and from no cookie, so a browser has nothing to send for it. A
/// browser caches a preflight's answer for up to an hour.
///
/// CORS only tells browsers which web apps may read the answers; it stops
/// no other client. Who may do what is still the policies' to decide.
fn cors(origins: Vec<HeaderValue>) -> Option<CorsLayer> {
    if origins.is_empty() {
        return None;
    }
    Some(
        CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods([
                Method::GET,
                Method::HEAD,
                Method::POST,
                Method::PUT,
                Method::DELETE,
            ])
            .allow_headers(CORS_REQUEST_HEADERS)
            .expose_headers(CORS_RESPONSE_HEADERS)
            .max_age(Duration::from_secs(60 * 60)),
    )
}

/// Runs GraphQL operations as the caller, which resolvers read with
/// `web::graphql_actor`, and in their session, which identity's resolvers
/// read.
///
/// The body is read up to [`MAX_BODY_BYTES`], and holds at most
/// `graphql::MAX_BATCH` operations, which `graphql::read_operations`
/// measures before async-graphql checks them. Past a limit, and when it is
/// not a GraphQL request, the caller gets a problem response, as over REST.
/// The operations share one `web::CostlyCalls`, so the request runs one
/// costly field, such as one that checks a password or sends an email.
///
/// A request that holds a mutation says that it may write, so that its
/// caller's next reads go to the writers ([`Follows`]): its `POST` alone does
/// not tell, as a query comes in one as well. It then reads from the writers
/// itself, every operation of its batch included.
async fn graphql(
    State((schema, answers)): State<(AppSchema, LargeAnswers)>,
    CurrentActor(actor): CurrentActor,
    session: Option<Extension<SessionId>>,
    follows: Option<Extension<Follows>>,
    web::Bytes(body): web::Bytes,
) -> Result<Response, ApiError> {
    let mut operations = read_operations(&body).await?;
    let who = Who::is(&actor);
    // Kept until the answers are JSON.
    let sizes = match answers.measure(who, &mut operations) {
        Ok(sizes) => sizes,
        Err(refused) => return Ok(refused.response()),
    };
    let writes = holds_mutation(&mut operations);
    let from_writer = writes && follows.is_some_and(|Extension(follows)| follows.writes(&actor));
    let mut operations = operations.data(actor).data(CostlyCalls::default());
    if let Some(Extension(session)) = session {
        operations = operations.data(session);
    }
    let execution = schema.execute_batch(operations);
    let mut answer = if from_writer {
        reading_from_writer(execution).await
    } else {
        execution.await
    };
    busy::ask_operations_again_later(&mut answer, &sizes);
    let response = answers.respond(who, answer, &sizes);
    // Each answer is the caller's own, and some carry tokens or a new
    // client secret: no cache may keep one, as over REST.
    let no_store = [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))];
    Ok((no_store, response).into_response())
}
