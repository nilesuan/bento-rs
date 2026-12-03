use std::{sync::Arc, time::Duration};

use async_graphql::http::GraphiQLSource;
use async_graphql_axum::GraphQL;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    response::Html,
    routing::get,
};
use kernel::SystemClock;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceBuilder;
use tower_http::{
    request_id::{MakeRequestUuid, PropagateRequestIdLayer, SetRequestIdLayer},
    timeout::TimeoutLayer,
    trace::TraceLayer,
};

use crate::{Modules, build_schema};

/// Everything the HTTP layer needs.
pub struct App {
    pub modules: Modules,
    /// Checked by `/health/ready`. `None` when running fully in memory.
    pub database: Option<PgPool>,
    pub request_timeout: Duration,
}

impl App {
    /// In-memory adapters and the system clock, for tests and demos.
    pub fn in_memory() -> Self {
        Self {
            modules: Modules::in_memory(Arc::new(SystemClock)),
            database: None,
            request_timeout: Duration::from_secs(30),
        }
    }

    /// The whole HTTP surface:
    ///
    /// - every module's REST routes under `/api/v1/...`
    /// - `POST /graphql` (queries and mutations), `GET /graphql` (GraphiQL)
    /// - `GET /health/live` and `GET /health/ready` (probes)
    pub fn router(self) -> Router {
        let schema = build_schema(&self.modules);

        Router::new()
            .merge(users_api::router(self.modules.users.clone()))
            .merge(orders_api::router(self.modules.orders.clone()))
            .route("/graphql", get(graphiql).post_service(GraphQL::new(schema)))
            .route("/health/live", get(live))
            .route("/health/ready", get(ready).with_state(self.database))
            .layer(
                ServiceBuilder::new()
                    .layer(SetRequestIdLayer::x_request_id(MakeRequestUuid))
                    // Right after the id is set, so every response carries it, even a 503
                    // produced by the timeout below.
                    .layer(PropagateRequestIdLayer::x_request_id())
                    .layer(
                        TraceLayer::new_for_http().make_span_with(|request: &Request| {
                            let request_id = request
                                .headers()
                                .get("x-request-id")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default();
                            tracing::info_span!(
                                "request",
                                method = %request.method(),
                                uri = %request.uri(),
                                request_id,
                            )
                        }),
                    )
                    .layer(TimeoutLayer::with_status_code(
                        StatusCode::SERVICE_UNAVAILABLE,
                        self.request_timeout,
                    )),
            )
    }
}

async fn graphiql() -> Html<String> {
    Html(GraphiQLSource::build().endpoint("/graphql").finish())
}

/// The process is up.
async fn live() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

/// The process can serve traffic: the database answers.
async fn ready(State(database): State<Option<PgPool>>) -> (StatusCode, Json<Value>) {
    if let Some(pool) = database
        && let Err(err) = platform::database::ping(&pool).await
    {
        tracing::warn!(error = %err, "readiness check failed");
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "unavailable" })),
        );
    }
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}
