//! What a request gets that a module's database is too busy for (ADR 0248),
//! where the module is a project's own: its adapter gives up after a limit of
//! its own, and says so with [`OutOfTime`].

use async_graphql::Object;
use axum::http::{Method, StatusCode, header};
use framework::{Host, Manifest, Module, Parts};
use kernel::{AppError, testing::TracedErrors};
use platform::busy::OutOfTime;
use serde_json::{Value, json};
use utoipa_axum::{router::OpenApiRouter, routes};
use web::{ApiError, graphql_error};

use crate::app::{a_program, start};

/// The module that keeps a book back for whoever asks for it. Its database
/// never answers.
struct Holds;

impl Module for Holds {
    type Query = HoldsQuery;
    type Mutation = HoldsMutation;

    fn manifest(&self) -> Manifest {
        Manifest::new("holds")
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<HoldsQuery, HoldsMutation>> {
        let routes = OpenApiRouter::new().routes(routes!(list_holds, hold_book));
        Ok(Parts::new(routes, HoldsQuery, HoldsMutation))
    }
}

fn no_answer() -> AppError {
    let cause = "the holds module's database did not answer within 5s";
    AppError::internal(OutOfTime(cause.to_owned()))
}

/// Lists the books kept back.
#[utoipa::path(get, path = "/api/v1/holds", tag = "holds", responses((status = OK)))]
async fn list_holds() -> ApiError {
    ApiError(no_answer())
}

/// Keeps a book back.
#[utoipa::path(post, path = "/api/v1/holds", tag = "holds", responses((status = CREATED)))]
async fn hold_book() -> ApiError {
    ApiError(no_answer())
}

struct HoldsQuery;

#[Object]
impl HoldsQuery {
    /// The books kept back.
    async fn holds(&self) -> async_graphql::Result<Vec<String>> {
        Err(graphql_error(no_answer()))
    }
}

struct HoldsMutation;

#[Object]
impl HoldsMutation {
    /// Keeps a book back.
    async fn hold_book(&self) -> async_graphql::Result<String> {
        Err(graphql_error(no_answer()))
    }
}

/// And it is told when to come again only if it has written nothing.
#[tokio::test]
async fn a_request_that_a_modules_database_is_too_busy_for_gets_a_503() {
    let app = start(&a_program().module(Holds).build()).await;
    let logged = TracedErrors::start();

    for (method, wait) in [(Method::GET, Some("5")), (Method::POST, None)] {
        let answer = app.send(method.clone(), "/api/v1/holds", None, None).await;
        assert_eq!(answer.status, StatusCode::SERVICE_UNAVAILABLE, "{method}");
        assert_eq!(answer.body["code"], "request.server_busy", "{method}");
        let told = answer.headers.get(header::RETRY_AFTER);
        assert_eq!(told.map(|wait| wait.to_str().unwrap()), wait, "{method}");
    }

    let (query, mutation) = ("{ holds }", "mutation { holdBook }");
    let batch = json!([{ "query": mutation }, { "query": query }, { "query": "{ __typename }" }]);
    let batch = app
        .send(Method::POST, "/graphql", None, Some(batch))
        .await
        .body;
    for (answer, wait) in [
        (&app.graphql_answer(None, query).await, json!(5)),
        (&app.graphql_answer(None, mutation).await, Value::Null),
        (&batch[0], Value::Null),
        (&batch[1], json!(5)),
    ] {
        let error = &answer["errors"][0]["extensions"];
        assert_eq!(error["code"], "SERVICE_UNAVAILABLE", "{answer}");
        assert_eq!(error["reason"], "request.server_busy", "{answer}");
        assert_eq!(error["retryAfter"], wait, "{answer}");
    }
    assert!(batch[2].get("errors").is_none(), "the others run: {batch}");

    assert_eq!(logged.events(), [], "nothing is broken");
}
