//! What HTTP itself refuses, before any use case runs: a path no route
//! has, a method a route does not take, a request that runs out of time.
//! Each answers in problem details, as every other error does.

use std::{convert::Infallible, time::Duration};

use axum::{
    body::{Body, Bytes},
    http::{Method, StatusCode, header},
    response::Response,
};
use http_body_util::Channel;
use serde_json::{Value, json};

use crate::support::{TestApp, TestResponse, TestUser, bearer};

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
async fn without_graphql_its_path_is_one_that_no_route_has() {
    let app = TestApp::without_graphql().await;

    let operation = json!({ "query": "{ __typename }" });
    for response in [
        app.post("/graphql", operation).await,
        app.get("/graphql").await,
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

/// Every policy: each of these 32 takes as much as one may, almost.
const LARGE: &str = "/api/v1/policies";

fn large_policy() -> Value {
    let resource = format!("urn:bento::access:policy/{}", "x".repeat(16_000));
    let statement =
        json!({ "Effect": "Allow", "Action": "access:GetPolicy", "Resource": resource });
    json!({ "document": { "Statement": statement } })
}

async fn ask_for_large(app: &TestApp, caller: &TestUser) -> Response {
    let headers = [(header::AUTHORIZATION, bearer(caller))];
    app.send_unread(Method::GET, LARGE, Body::empty(), &headers)
        .await
}

/// As many answers of `admin`'s that they have not taken as one caller may
/// have.
async fn untaken_answers(app: &TestApp, admin: &TestUser) -> Vec<Response> {
    for n in 0..32 {
        let policy = format!("{LARGE}/long-{n}");
        let put = app.put_json_as(admin, &policy, large_policy()).await;
        assert_eq!(put.status, StatusCode::OK, "{put:?}");
    }
    let mut untaken = Vec::new();
    // 8 MiB, in answers of more than half a MB.
    for _ in 0..20 {
        let answer = ask_for_large(app, admin).await;
        if answer.status() != StatusCode::OK {
            break;
        }
        untaken.push(answer);
    }
    untaken
}

/// Large ones, that is, which take the server's memory until then.
#[tokio::test]
async fn answers_that_a_caller_has_not_taken_leave_less_room_for_their_next() {
    let app = TestApp::with_openapi().await;
    let ada = app.admin("ada@example.com").await;
    let bob = app.admin("bob@example.com").await;
    let mut untaken = untaken_answers(&app, &ada).await;

    let refused = app.get_as(&ada, LARGE).await;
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
        (&bob, LARGE),
    ] {
        let answer = app.get_as(caller, path).await;
        assert_eq!(answer.status, StatusCode::OK, "{path}");
    }

    // She takes one of them.
    untaken.pop();
    let next = ask_for_large(&app, &ada).await;
    assert_eq!(next.status(), StatusCode::OK);
}

/// GraphQL has room of its own to put an answer together in, which takes far
/// more memory than its JSON.
#[tokio::test]
async fn a_caller_with_too_many_untaken_answers_still_gets_small_ones_of_graphql() {
    let app = TestApp::in_memory().await;
    let ada = app.admin("ada@example.com").await;
    let _untaken = untaken_answers(&app, &ada).await;
    let names: String = (0..30).map(|i| format!("n{i}: name ")).collect();
    let small = format!("{{ policies {{ {names} }} }}");
    // Twice as much as each of her answers holds: as much as one, without the
    // rest of it, may just fit in what they left.
    let large = "{ policies { document again: document } }";
    let documents: String = (0..40).map(|i| format!("d{i}: document ")).collect();
    let mutation = format!(
        r#"mutation($document: JSON!) {{
            putPolicy(name: "new", input: {{ document: $document }}) {{ {documents} }}
        }}"#
    );

    let ask = async |query: &str, variables: Value| {
        let operation = json!({ "query": query, "variables": variables });
        app.post_as(&ada, "/graphql", operation).await
    };

    let small = ask(&small, json!({})).await;
    let large = ask(large, json!({})).await;
    let saved = ask(&mutation, large_policy()).await;

    assert_eq!(small.status, StatusCode::OK, "{small:?}");
    assert_eq!(small.body["errors"], Value::Null);
    assert_problem(
        &large,
        StatusCode::TOO_MANY_REQUESTS,
        "request.too_many_large_answers",
    );
    assert_eq!(large.headers[header::RETRY_AFTER], "5");
    // Whoever sends this one again makes the change twice.
    assert_problem(
        &saved,
        StatusCode::SERVICE_UNAVAILABLE,
        "request.at_capacity",
    );
    assert_eq!(saved.headers.get(header::RETRY_AFTER), None);
    let new = app.get_as(&ada, "/api/v1/policies/new").await;
    assert_eq!(new.status, StatusCode::OK);
}
