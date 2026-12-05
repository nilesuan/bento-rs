use std::{sync::Arc, time::Duration};

use async_graphql::http::GraphiQLSource;
use async_graphql_axum::GraphQLResponse;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
};
use kernel::AppError;
use opentelemetry::global;
use platform::resources::Resources;
use serde_json::{Value, json};
use tower::ServiceBuilder;
use tower_http::request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer};

use web::{ApiError, CostlyCalls, CurrentActor};

use crate::{
    AppSchema, Modules,
    auth::{self, Auth, ClientIp},
    build_schema,
    graphql::read_operations,
    observability::{self, HttpMetrics},
};

/// Everything the HTTP layer needs.
pub struct App {
    pub modules: Modules,
    /// Every database and cache server. `/health/ready` checks the
    /// databases. `None` when running fully in memory.
    pub resources: Option<Arc<Resources>>,
    pub request_timeout: Duration,
    /// Where callers' addresses come from.
    pub client_ip: ClientIp,
    /// The largest file upload accepted, in bytes (`FILES_MAX_BYTES`).
    /// Larger ones get a 413.
    pub max_upload_bytes: usize,
}

impl App {
    /// The whole HTTP surface:
    ///
    /// - every module's REST routes under `/api/v1/...`
    /// - `POST /graphql` (queries and mutations), `GET /graphql` (GraphiQL)
    /// - `GET /health/live` and `GET /health/ready` (probes)
    ///
    /// Every request is traced and measured (`observability.rs`), then goes
    /// through [`auth::resolve_actor`], which turns its access token and
    /// address into the caller that use cases check.
    ///
    /// Every error answers in problem details, `application/problem+json`:
    /// those of the use cases and extractors, and those of HTTP itself, an
    /// unknown path (404 `request.unknown_route`), a method the route does
    /// not take (405 `request.method_not_allowed`, with `Allow`), and a
    /// request that runs out of time (503 `request.timeout`). The OAuth
    /// token endpoint's own errors keep OAuth's format.
    /// Serve it with `into_make_service_with_connect_info::<SocketAddr>()`
    /// so that the peer's address is known.
    pub fn router(self) -> Router {
        let schema = build_schema(&self.modules);

        Router::new()
            .merge(identity_api::router(self.modules.identity.clone()))
            .merge(users_api::router(self.modules.users.clone()))
            .merge(access_api::router(self.modules.access.clone()))
            .merge(orders_api::router(self.modules.orders.clone()))
            .merge(files_api::router(
                self.modules.files.clone(),
                self.max_upload_bytes,
            ))
            .merge(features_api::router(self.modules.features.clone()))
            .merge(jobs_api::router(self.modules.jobs.clone()))
            .route("/graphql", get(graphiql).post(graphql).with_state(schema))
            .route("/health/live", get(live))
            .route("/health/ready", get(ready).with_state(self.resources))
            .fallback(unknown_route)
            // After every route: it applies to the routes there are.
            .method_not_allowed_fallback(method_not_allowed)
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
                        HttpMetrics::new(&global::meter(env!("CARGO_PKG_NAME"))),
                        observability::observe,
                    ))
                    .layer(middleware::from_fn_with_state(
                        self.request_timeout,
                        time_out,
                    )),
            )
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

/// Runs GraphQL operations as the caller, which resolvers read with
/// `web::graphql_actor`.
///
/// The body is read up to axum's default limit, 2 MB, and holds at most
/// `graphql::MAX_BATCH` operations; past either, and when it is not a
/// GraphQL request, the caller gets a problem response, as over REST. The
/// operations share one `web::CostlyCalls`, so the request runs one field
/// that checks a password or sends an email.
async fn graphql(
    State(schema): State<AppSchema>,
    CurrentActor(actor): CurrentActor,
    web::Bytes(body): web::Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let operations = read_operations(&body).await?;
    let response: GraphQLResponse = schema
        .execute_batch(operations.data(actor).data(CostlyCalls::default()))
        .await
        .into();
    // Each answer is the caller's own, and some carry tokens or a new
    // client secret: no cache may keep one, as over REST.
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        response,
    ))
}

async fn graphiql() -> Html<String> {
    Html(GraphiQLSource::build().endpoint("/graphql").finish())
}

/// The process is up.
async fn live() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// The process can serve traffic: every database answers, writers and
/// readers alike. Caches are left out: requests work without them, so a
/// cache outage must not take every instance out of service.
async fn ready(State(resources): State<Option<Arc<Resources>>>) -> (StatusCode, Json<Value>) {
    if let Some(resources) = resources
        && let Err(err) = resources.check_databases().await
    {
        tracing::warn!(error = %err, "readiness check failed");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unavailable" })),
        );
    }
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}
