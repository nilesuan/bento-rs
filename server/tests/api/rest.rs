//! Users, orders, errors and probes over REST.

use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::support::{PASSWORD, TestApp};

#[tokio::test]
async fn signed_in_users_see_themselves() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    assert_eq!(me.body["id"], ada.id.as_str());
    assert_eq!(me.body["email"], "ada@example.com");
    assert_eq!(me.body["name"], "Ada Lovelace");
    assert!(me.body["createdAt"].is_string());

    let by_id = app.get_as(&ada, &format!("/api/v1/users/{}", ada.id)).await;
    assert_eq!(by_id.status, StatusCode::OK);
    assert_eq!(by_id.body, me.body);
}

#[tokio::test]
async fn other_users_are_hidden_unless_a_policy_lets_you_read_them() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;

    let other = app.get_as(&bob, &format!("/api/v1/users/{}", ada.id)).await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
    assert_eq!(other.body["code"], "users.not_found");

    let list = app.get_as(&bob, "/api/v1/users").await;
    assert_eq!(list.status, StatusCode::FORBIDDEN);
    assert_eq!(list.body["code"], "authorization.denied");

    let anonymous = app.get("/api/v1/users/me").await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["code"], "authentication.required");
    assert_eq!(anonymous.headers["www-authenticate"], "Bearer");
}

#[tokio::test]
async fn admins_list_and_read_every_user() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let users = app.get_as(&admin, "/api/v1/users?limit=10").await;
    assert_eq!(users.status, StatusCode::OK);
    assert_eq!(users.body["items"].as_array().map(Vec::len), Some(2));
    assert_eq!(
        users.body["nextCursor"],
        json!(null),
        "one page holds them all"
    );
    assert_eq!(users.body["previousCursor"], json!(null));

    let user = app
        .get_as(&admin, &format!("/api/v1/users/{}", ada.id))
        .await;
    assert_eq!(user.status, StatusCode::OK);
    assert_eq!(user.body["email"], "ada@example.com");

    let unknown = app
        .get_as(&admin, &format!("/api/v1/users/{}", Uuid::now_v7()))
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.body["code"], "users.not_found");
}

#[tokio::test]
async fn errors_are_problem_details_with_a_stable_code() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;

    let response = app
        .post(
            "/api/v1/auth/sign-up",
            json!({ "email": "ADA@example.com", "name": "Ada", "password": PASSWORD }),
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
    let app = TestApp::in_memory().await;

    let response = app
        .post(
            "/api/v1/auth/sign-up",
            json!({ "email": "nope", "name": "Ada", "password": PASSWORD }),
        )
        .await;

    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(response.body["code"], "users.invalid_email");
}

#[tokio::test]
async fn malformed_requests_get_the_same_error_format() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;

    let body = app.post_raw("/api/v1/auth/sign-in", "{ not json").await;
    assert_eq!(body.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body.body["code"], "request.invalid_body");

    // Over the limit for a body, 64 KiB.
    let huge = format!(r#"{{"email": "{}"}}"#, "a".repeat(64 * 1024));
    let too_large = app.post_raw("/api/v1/auth/sign-in", &huge).await;
    assert_eq!(too_large.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(too_large.body["code"], "request.too_large");

    let path = app.get_as(&admin, "/api/v1/users/not-a-uuid").await;
    assert_eq!(path.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(path.body["code"], "request.invalid_path");

    let query = app.get_as(&admin, "/api/v1/users?limit=1&limit=2").await;
    assert_eq!(query.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(query.body["code"], "request.invalid_query");

    let page = app.get_as(&admin, "/api/v1/users?limit=0").await;
    assert_eq!(page.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(page.body["code"], "page.invalid_limit");
}

#[tokio::test]
async fn lists_are_read_a_page_at_a_time() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    for name in ["ada", "bob", "cy"] {
        app.sign_up(&format!("{name}@example.com")).await;
    }
    let emails = |page: &serde_json::Value| -> Vec<String> {
        let items = page["items"].as_array().expect("items");
        items
            .iter()
            .map(|user| user["email"].as_str().expect("an email").to_owned())
            .collect()
    };
    let all = emails(&app.get_as(&admin, "/api/v1/users").await.body);
    assert_eq!(all.len(), 4);

    let first = app.get_as(&admin, "/api/v1/users?limit=3").await.body;
    assert_eq!(emails(&first), all[..3]);
    assert_eq!(first["previousCursor"], json!(null), "the first page");
    let next = first["nextCursor"].as_str().expect("a next page");

    let second = app
        .get_as(&admin, &format!("/api/v1/users?limit=3&after={next}"))
        .await
        .body;
    assert_eq!(emails(&second), all[3..]);
    assert_eq!(second["nextCursor"], json!(null), "the last page");
    let previous = second["previousCursor"].as_str().expect("a previous page");

    let back = app
        .get_as(&admin, &format!("/api/v1/users?limit=3&before={previous}"))
        .await
        .body;
    assert_eq!(back, first, "back where it started, cursors included");

    for (query, code) in [
        ("after=not-a-cursor", "page.invalid_cursor"),
        (
            &*format!("after={next}&before={previous}"),
            "page.invalid_cursor",
        ),
        ("limit=101", "page.invalid_limit"),
    ] {
        let refused = app.get_as(&admin, &format!("/api/v1/users?{query}")).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        assert_eq!(refused.body["code"], code, "{query}");
    }
    for list in ["/api/v1/users", "/api/v1/orders", "/api/v1/files"] {
        for limit in ["0", "101", "-1", "4294967296", "lots"] {
            let refused = app.get_as(&admin, &format!("{list}?limit={limit}")).await;
            assert_eq!(
                refused.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{list} {limit}"
            );
            assert_eq!(refused.body["code"], "page.invalid_limit", "{list} {limit}");
        }
        let default = app.get_as(&admin, list).await;
        assert_eq!(default.status, StatusCode::OK, "{list}: {default:?}");
    }
}

#[tokio::test]
async fn an_order_total_is_at_most_what_graphql_can_send() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let largest = app
        .post_as(
            &ada,
            "/api/v1/orders",
            json!({ "totalCents": 2_147_483_647_i64 }),
        )
        .await;
    let over = app
        .post_as(
            &ada,
            "/api/v1/orders",
            json!({ "totalCents": 2_147_483_648_i64 }),
        )
        .await;

    assert_eq!(largest.status, StatusCode::CREATED, "{largest:?}");
    assert_eq!(largest.body["totalCents"], 2_147_483_647_i64);
    assert_eq!(over.status, StatusCode::UNPROCESSABLE_ENTITY, "{over:?}");
    assert_eq!(over.body["code"], "orders.total_too_large");
}

#[tokio::test]
async fn customers_place_list_and_cancel_their_orders() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
    assert_eq!(placed.body["status"], "PLACED");
    assert_eq!(placed.body["totalCents"], 4200);
    assert_eq!(placed.body["customerId"], ada.id.as_str());
    let id = placed.body["id"].as_str().expect("an id");

    let listed = app.get_as(&ada, "/api/v1/orders").await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body["items"].as_array().map(Vec::len), Some(1));

    // A field or filter the routes do not know is refused, never ignored.
    let stale = app
        .post_as(
            &ada,
            "/api/v1/orders",
            json!({ "customerId": ada.id.as_str(), "totalCents": 4200 }),
        )
        .await;
    assert_eq!(stale.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(stale.body["code"], "request.invalid_body");
    let misspelt = app
        .get_as(&ada, &format!("/api/v1/orders?customer_id={}", ada.id))
        .await;
    assert_eq!(misspelt.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(misspelt.body["code"], "request.invalid_query");

    let cancel = format!("/api/v1/orders/{id}/cancel");
    let cancelled = app.post_empty_as(&ada, &cancel).await;
    assert_eq!(cancelled.status, StatusCode::OK);
    assert_eq!(cancelled.body["status"], "CANCELLED");
    assert!(cancelled.body["cancelledAt"].is_string());

    let again = app.post_empty_as(&ada, &cancel).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.body["code"], "orders.already_cancelled");
}

#[tokio::test]
async fn orders_are_private_to_their_customer() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    let id = placed.body["id"].as_str().expect("an id");

    let read = app.get_as(&bob, &format!("/api/v1/orders/{id}")).await;
    assert_eq!(read.status, StatusCode::NOT_FOUND);
    assert_eq!(read.body["code"], "orders.not_found");

    let cancel = app
        .post_empty_as(&bob, &format!("/api/v1/orders/{id}/cancel"))
        .await;
    assert_eq!(cancel.status, StatusCode::NOT_FOUND);

    let list = app
        .get_as(&bob, &format!("/api/v1/orders?customerId={}", ada.id))
        .await;
    assert_eq!(list.status, StatusCode::FORBIDDEN);
    assert_eq!(list.body["code"], "authorization.denied");

    let anonymous = app
        .post("/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["code"], "authentication.required");
}

#[tokio::test]
async fn support_staff_read_any_order_but_cannot_cancel_it() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    let id = placed.body["id"].as_str().expect("an id");

    let read = app.get_as(&support, &format!("/api/v1/orders/{id}")).await;
    assert_eq!(read.status, StatusCode::OK);
    let list = app
        .get_as(&support, &format!("/api/v1/orders?customerId={}", ada.id))
        .await;
    assert_eq!(list.body["items"].as_array().map(Vec::len), Some(1));

    let cancel = app
        .post_empty_as(&support, &format!("/api/v1/orders/{id}/cancel"))
        .await;
    assert_eq!(cancel.status, StatusCode::FORBIDDEN);
    assert_eq!(cancel.body["code"], "authorization.denied");
}

/// A policy that hides an order from a read hides it from the list too:
/// the list refuses any page that holds the order, and names no order. It
/// does so for a deny of reading alone, since the list returns what a read
/// returns (ADR 0071).
#[tokio::test]
async fn an_order_hidden_from_support_refuses_every_list_that_holds_it() {
    let orders = "query($id: UUID!) { orders(customerId: $id) { nodes { totalCents } } }";
    for actions in [
        json!(["orders:GetOrder", "orders:ListOrders"]),
        json!("orders:GetOrder"),
    ] {
        let app = TestApp::in_memory().await;
        let ada = app.sign_up("ada@example.com").await;
        let admin = app.admin("admin@example.com").await;
        let support = app.user_with_role("support@example.com", "support").await;
        app.grant(
            &admin,
            "support",
            "NoLargeOrders",
            json!({ "Statement": {
                "Effect": "Deny",
                "Action": actions,
                "Resource": "urn:bento::orders:order/*",
                "Condition": { "NumericGreaterThan": { "orders:TotalCents": 100_000 } }
            } }),
        )
        .await;
        let list = format!("/api/v1/orders?customerId={}", ada.id);
        app.post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
            .await;
        let small = app.get_as(&support, &list).await;
        assert_eq!(small.status, StatusCode::OK, "{actions}: {small:?}");
        assert_eq!(small.body["items"].as_array().map(Vec::len), Some(1));

        let placed = app
            .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 250_000 }))
            .await;
        let id = placed.body["id"].as_str().expect("an id");

        let read = app.get_as(&support, &format!("/api/v1/orders/{id}")).await;
        assert_eq!(read.status, StatusCode::NOT_FOUND, "{actions}: {read:?}");
        let refused = app.get_as(&support, &list).await;
        assert_eq!(
            refused.status,
            StatusCode::FORBIDDEN,
            "{actions}: {refused:?}"
        );
        assert_eq!(refused.body["code"], "authorization.denied");
        let detail = refused.body["detail"].as_str().expect("a detail");
        assert!(!detail.contains(id), "it names no order: {detail}");
        let refused = app
            .graphql_as(&support, orders, json!({ "id": ada.id }))
            .await;
        let error = &refused["errors"][0];
        assert_eq!(error["extensions"]["code"], "FORBIDDEN", "{refused}");
        assert_eq!(error["extensions"]["reason"], "authorization.denied");
        let message = error["message"].as_str().expect("a message");
        assert!(!message.contains(id), "it names no order: {message}");
        let own = app.get_as(&ada, "/api/v1/orders").await;
        assert_eq!(
            own.body["items"].as_array().map(Vec::len),
            Some(2),
            "the customer still lists both: {own:?}"
        );
    }
}

#[tokio::test]
async fn health_probes_answer() {
    let app = TestApp::in_memory().await;

    assert_eq!(app.get("/health/live").await.status, StatusCode::OK);
    assert_eq!(app.get("/health/ready").await.status, StatusCode::OK);
}

#[tokio::test]
async fn once_stopping_only_readiness_fails_and_every_request_is_still_served() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    app.begin_stopping();

    let ready = app.get("/health/ready").await;
    assert_eq!(ready.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(ready.body["status"], "stopping");
    // Plain JSON, as the probes always answer, not a problem.
    assert_eq!(ready.content_type.as_deref(), Some("application/json"));
    assert_eq!(app.get("/health/live").await.status, StatusCode::OK);
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    let me = app.graphql_as(&ada, "{ me { email } }", json!({})).await;
    assert_eq!(me["data"]["me"]["email"], "ada@example.com", "{me}");
    let grace = app.sign_up("grace@example.com").await;
    assert!(!grace.access_token.is_empty());
}

#[tokio::test]
async fn every_response_carries_a_request_id() {
    let app = TestApp::in_memory().await;

    for response in [
        app.get("/health/live").await,
        app.get("/api/v1/users/me").await,
    ] {
        let request_id = response
            .headers
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_else(|| panic!("no x-request-id on {response:?}"));
        assert!(Uuid::parse_str(request_id).is_ok(), "{request_id}");
    }
}

#[tokio::test]
async fn a_nul_in_text_is_refused_before_it_reaches_the_database() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;

    let sign_up = app
        .post(
            "/api/v1/auth/sign-up",
            json!({ "email": "a\u{0}@b.co", "name": "Ada", "password": PASSWORD }),
        )
        .await;
    let named = app
        .post(
            "/api/v1/auth/sign-up",
            json!({ "email": "ada@example.com", "name": "Ada\u{0}", "password": PASSWORD }),
        )
        .await;
    let sign_in = app.sign_in("a\u{0}@b.co", PASSWORD).await;
    let reset = app
        .post(
            "/api/v1/auth/request-password-reset",
            json!({ "email": "a\u{0}@b.co" }),
        )
        .await;
    let role = app
        .put_json_as(
            &admin,
            "/api/v1/roles/triage",
            json!({ "description": "Answers\u{0}tickets" }),
        )
        .await;

    assert_eq!(sign_up.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(sign_up.body["code"], "users.invalid_email");
    assert_eq!(named.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(named.body["code"], "users.invalid_name");
    assert!(
        sign_in.status.is_client_error(),
        "{}: {}",
        sign_in.status,
        sign_in.body
    );
    assert!(
        reset.status.is_client_error() || reset.status.is_success(),
        "{}",
        reset.status
    );
    assert_eq!(role.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(role.body["code"], "access.invalid_description");
}
