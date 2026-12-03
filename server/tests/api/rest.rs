use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::support::{TestApp, register_user};

#[tokio::test]
async fn registers_fetches_and_lists_users() {
    let app = TestApp::in_memory();
    let id = register_user(&app, "ada@example.com").await;

    let user = app.get(&format!("/api/v1/users/{id}")).await;
    assert_eq!(user.status, StatusCode::OK);
    assert_eq!(user.body["email"], "ada@example.com");
    assert_eq!(user.body["name"], "Ada Lovelace");
    assert!(user.body["createdAt"].is_string());

    let users = app.get("/api/v1/users?limit=10").await;
    assert_eq!(users.status, StatusCode::OK);
    assert_eq!(users.body.as_array().map(Vec::len), Some(1));
}

#[tokio::test]
async fn errors_are_problem_details_with_a_stable_code() {
    let app = TestApp::in_memory();
    register_user(&app, "ada@example.com").await;

    let response = app
        .post(
            "/api/v1/users",
            json!({ "email": "ADA@example.com", "name": "Ada" }),
        )
        .await;

    assert_eq!(response.status, StatusCode::CONFLICT);
    assert_eq!(
        response.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(response.body["code"], "users.email_taken");
    assert_eq!(response.body["status"], 409);
    assert_eq!(response.body["title"], "Conflict");
}

#[tokio::test]
async fn invalid_input_is_a_422() {
    let app = TestApp::in_memory();

    let response = app
        .post("/api/v1/users", json!({ "email": "nope", "name": "Ada" }))
        .await;

    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.body["code"], "users.invalid_email");
}

#[tokio::test]
async fn malformed_requests_get_the_same_error_format() {
    let app = TestApp::in_memory();

    let body = app.post_raw("/api/v1/users", "{ not json").await;
    assert_eq!(body.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body.body["code"], "request.invalid_body");

    let path = app.get("/api/v1/users/not-a-uuid").await;
    assert_eq!(path.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(path.body["code"], "request.invalid_path");

    let query = app.get("/api/v1/users?limit=lots").await;
    assert_eq!(query.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(query.body["code"], "request.invalid_query");

    let page = app.get("/api/v1/users?limit=0").await;
    assert_eq!(page.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(page.body["code"], "page.invalid_limit");
}

#[tokio::test]
async fn an_unknown_user_is_a_404() {
    let app = TestApp::in_memory();

    let response = app.get(&format!("/api/v1/users/{}", Uuid::now_v7())).await;

    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_eq!(response.body["code"], "users.not_found");
}

#[tokio::test]
async fn places_lists_and_cancels_orders() {
    let app = TestApp::in_memory();
    let customer = register_user(&app, "ada@example.com").await;

    let placed = app
        .post(
            "/api/v1/orders",
            json!({ "customerId": customer, "totalCents": 4200 }),
        )
        .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
    assert_eq!(placed.body["status"], "PLACED");
    assert_eq!(placed.body["totalCents"], 4200);
    let id = placed.body["id"].as_str().expect("an id");

    let listed = app
        .get(&format!("/api/v1/orders?customerId={customer}"))
        .await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body.as_array().map(Vec::len), Some(1));

    let cancelled = app.post_empty(&format!("/api/v1/orders/{id}/cancel")).await;
    assert_eq!(cancelled.status, StatusCode::OK);
    assert_eq!(cancelled.body["status"], "CANCELLED");
    assert!(cancelled.body["cancelledAt"].is_string());

    let again = app.post_empty(&format!("/api/v1/orders/{id}/cancel")).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.body["code"], "orders.already_cancelled");
}

#[tokio::test]
async fn an_order_needs_an_existing_customer() {
    let app = TestApp::in_memory();

    let response = app
        .post(
            "/api/v1/orders",
            json!({ "customerId": Uuid::now_v7(), "totalCents": 4200 }),
        )
        .await;

    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.body["code"], "orders.unknown_customer");
}

#[tokio::test]
async fn health_probes_answer() {
    let app = TestApp::in_memory();

    assert_eq!(app.get("/health/live").await.status, StatusCode::OK);
    assert_eq!(app.get("/health/ready").await.status, StatusCode::OK);
}

#[tokio::test]
async fn every_response_carries_a_request_id() {
    let app = TestApp::in_memory();

    for response in [
        app.get("/health/live").await,
        app.get(&format!("/api/v1/users/{}", uuid::Uuid::now_v7()))
            .await,
    ] {
        let request_id = response
            .headers
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_else(|| panic!("no x-request-id on {response:?}"));
        assert!(uuid::Uuid::parse_str(request_id).is_ok(), "{request_id}");
    }
}
