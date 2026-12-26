//! What HTTP itself refuses, before any use case runs: a path no route
//! has, a method a route does not take, a request that runs out of time.
//! Each answers in problem details, as every other error does.

use std::{convert::Infallible, time::Duration};

use axum::{
    body::{Body, Bytes},
    http::{Method, StatusCode, header},
};
use http_body_util::Channel;
use serde_json::json;

use crate::support::{TestApp, TestResponse, bearer};

/// Checks that `response` is a problem with `status` and `code`, that says
/// which request it answers.
fn assert_problem(response: &TestResponse, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{response:?}");
    assert_eq!(
        response.content_type.as_deref(),
        Some("application/problem+json"),
        "{response:?}"
    );
    assert_eq!(response.body["code"], code, "{response:?}");
    assert_eq!(response.body["status"], status.as_u16());
    assert_eq!(
        response.body["title"],
        status.canonical_reason().expect("a reason")
    );
    assert!(
        response.body["detail"]
            .as_str()
            .is_some_and(|detail| !detail.is_empty()),
        "{response:?}"
    );
    assert!(
        response.headers.contains_key("x-request-id"),
        "{response:?}"
    );
}

#[tokio::test]
async fn a_path_that_no_route_has_is_a_problem() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    for response in [
        app.get("/api/v1/nothing-here").await,
        app.get("/").await,
        app.get_as(&ada, "/api/v2/users/me").await,
        app.post("/api/v1/orders/x/y/z", json!({})).await,
    ] {
        assert_problem(&response, StatusCode::NOT_FOUND, "request.unknown_route");
    }
}

#[tokio::test]
async fn a_method_that_a_route_does_not_take_is_a_problem_that_lists_those_it_takes() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    for (method, uri, allowed) in [
        (Method::DELETE, "/api/v1/users/me", "GET,HEAD"),
        (Method::PUT, "/api/v1/orders", "GET,HEAD,POST"),
        // A route whose methods share a layer, the body limit.
        (Method::PATCH, "/api/v1/files", "GET,HEAD,POST"),
        (Method::DELETE, "/graphql", "POST"),
        // GraphiQL, unless APP_GRAPHIQL is set.
        (Method::GET, "/graphql", "POST"),
        (Method::POST, "/health/live", "GET,HEAD"),
        // Not a token request, so not an OAuth error either.
        (Method::GET, "/api/v1/auth/token", "POST"),
        // Where a person lets an app in, whether any is let in or not.
        (Method::POST, "/oauth/authorize", "GET,HEAD"),
        (
            Method::POST,
            "/.well-known/oauth-authorization-server",
            "GET,HEAD",
        ),
    ] {
        let headers = [(
            header::AUTHORIZATION,
            format!("Bearer {}", ada.access_token),
        )];
        let response = app.send_with(method.clone(), uri, None, &headers).await;

        assert_problem(
            &response,
            StatusCode::METHOD_NOT_ALLOWED,
            "request.method_not_allowed",
        );
        assert_eq!(response.headers[header::ALLOW], allowed, "{method} {uri}");
    }
}

#[tokio::test]
async fn a_request_that_runs_out_of_time_is_a_problem() {
    const ORIGIN: &str = "https://app.example.com";

    for cors_enabled in [false, true] {
        let origins: &[&str] = if cors_enabled { &[ORIGIN] } else { &[] };
        let app = TestApp::with_request_timeout_and_cors(Duration::from_millis(50), origins).await;
        // A body that never ends: the handler waits for it until the time is up.
        let (_still_sending, body) = Channel::<Bytes, Infallible>::new(1);
        let headers = [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::ORIGIN, ORIGIN.to_owned()),
        ];

        let response = app
            .send_raw(Method::POST, "/graphql", Body::new(body), &headers)
            .await
            .json();

        assert_problem(
            &response,
            StatusCode::SERVICE_UNAVAILABLE,
            "request.timeout",
        );
        assert_eq!(
            response.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            cors_enabled
                .then(|| axum::http::HeaderValue::from_static(ORIGIN))
                .as_ref(),
        );
    }
}

/// Large ones, that is, which take the server's memory until then.
#[tokio::test]
async fn answers_that_a_caller_has_not_taken_leave_less_room_for_their_next() {
    let app = TestApp::with_openapi().await;
    let ada = app.admin("ada@example.com").await;
    let bob = app.admin("bob@example.com").await;
    // Each policy takes as much as one may, almost.
    let resource = format!("urn:bento::access:policy/{}", "x".repeat(16_000));
    let statement =
        json!({ "Effect": "Allow", "Action": "access:GetPolicy", "Resource": resource });
    for n in 0..32 {
        let policy = format!("/api/v1/policies/long-{n}");
        let document = json!({ "document": { "Statement": statement } });
        let put = app.put_json_as(&ada, &policy, document).await;
        assert_eq!(put.status, StatusCode::OK, "{put:?}");
    }
    let large = "/api/v1/policies";
    let headers = [(header::AUTHORIZATION, bearer(&ada))];
    let ask = async || {
        let answer = app.send_unread(Method::GET, large, Body::empty(), &headers);
        answer.await
    };

    let mut untaken = Vec::new();
    // 16 MiB, in answers of more than half a MB.
    for _ in 0..40 {
        let answer = ask().await;
        if answer.status() != StatusCode::OK {
            break;
        }
        untaken.push(answer);
    }

    let refused = app.get_as(&ada, large).await;
    assert_problem(
        &refused,
        StatusCode::TOO_MANY_REQUESTS,
        "request.too_many_large_answers",
    );
    assert_eq!(refused.headers[header::RETRY_AFTER], "5");
    for (caller, path) in [
        // A small one needs no room.
        (&ada, "/api/v1/users/me"),
        // Nor does one that is the same for all, which the server keeps anyway.
        (&ada, "/api/openapi.json"),
        // The others have their own.
        (&bob, large),
    ] {
        let answer = app.get_as(caller, path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
    }

    // She takes one of them.
    untaken.pop();
    assert_eq!(ask().await.status(), StatusCode::OK);
}
