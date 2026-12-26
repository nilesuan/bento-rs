//! The limits on attempts at the account flows (ADR 0038), end to end:
//! past them, REST answers 429 with `Retry-After`, and GraphQL
//! `TOO_MANY_REQUESTS` with `retryAfter`. The token endpoint's, in OAuth's
//! form, are in `service_accounts.rs`, and those of the page where a person
//! lets an app in, in `connected_apps.rs`.

use std::num::NonZeroU32;

use axum::http::{HeaderName, Method, StatusCode, header};
use identity_domain::Limit;
use kernel::TimeDelta;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{CLIENT_IP_HEADER, PASSWORD, TestApp, TestResponse};

/// `max` attempts in 15 minutes.
fn limit(max: u32) -> Option<Limit> {
    Some(Limit {
        max: NonZeroU32::new(max).expect("not zero"),
        window: TimeDelta::minutes(15),
    })
}

/// POSTs `body` as JSON, from the address `ip`.
async fn post_from(app: &TestApp, ip: &str, uri: &str, body: Value) -> TestResponse {
    let headers = [(HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned())];
    app.send_with(Method::POST, uri, Some(body.to_string()), &headers)
        .await
}

/// Runs a GraphQL operation anonymously, from the address `ip`.
async fn graphql_from(app: &TestApp, ip: &str, query: &str, variables: Value) -> Value {
    let body = json!({ "query": query, "variables": variables });
    let response = post_from(app, ip, "/graphql", body).await;
    assert_eq!(response.status, StatusCode::OK, "{response:?}");
    response.body
}

/// Checks that a REST response is the refusal of an attempt past a limit.
fn assert_refused(response: &TestResponse) {
    assert_eq!(
        response.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{response:?}"
    );
    assert_eq!(
        response.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(response.body["code"], "identity.too_many_attempts");
    let wait: u64 = response.headers[header::RETRY_AFTER]
        .to_str()
        .expect("text")
        .parse()
        .expect("seconds");
    assert!((1..=15 * 60).contains(&wait), "{wait}");
}

/// Checks that a GraphQL response is the refusal of an attempt past a
/// limit.
fn assert_refused_over_graphql(body: &Value) {
    let error = &body["errors"][0];
    assert_eq!(error["extensions"]["code"], "TOO_MANY_REQUESTS", "{body}");
    assert_eq!(error["extensions"]["reason"], "identity.too_many_attempts");
    let wait = error["extensions"]["retryAfter"].as_u64().expect("seconds");
    assert!((1..=15 * 60).contains(&wait), "{wait}");
}

const SIGN_IN: &str = "mutation($email: String!, $password: String!) {
    signIn(input: { email: $email, password: $password }) { userId }
}";

#[tokio::test]
async fn an_account_tried_too_often_is_refused_over_rest_and_graphql() {
    // The defaults: 10 sign-ins at an email in 15 minutes, from anywhere.
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;
    for n in 0..10 {
        let ip = format!("198.51.100.{n}");
        let wrong = post_from(
            &app,
            &ip,
            "/api/v1/auth/sign-in",
            json!({ "email": "ada@example.com", "password": "a wrong guess" }),
        )
        .await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "{wrong:?}");
    }

    let right = app.sign_in("ADA@example.com", PASSWORD).await;
    let over_graphql = app
        .graphql(
            SIGN_IN,
            json!({ "email": "ada@example.com", "password": PASSWORD }),
        )
        .await;

    assert_refused(&right);
    assert_refused_over_graphql(&over_graphql);
    assert_eq!(
        app.sign_in("bob@example.com", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED,
        "another email is counted apart"
    );
}

#[tokio::test]
async fn an_address_that_tries_too_often_is_refused_whatever_it_tries() {
    let app = TestApp::with_attempt_limits(|limits| {
        limits.sign_in.per_address = limit(2);
        limits.sign_up.per_address = limit(2);
    })
    .await;
    let ip = "203.0.113.7";
    for n in 0..2 {
        let signed_up = post_from(
            &app,
            ip,
            "/api/v1/auth/sign-up",
            json!({ "email": format!("user{n}@example.com"), "name": "Ada", "password": PASSWORD }),
        )
        .await;
        assert_eq!(signed_up.status, StatusCode::CREATED, "{signed_up:?}");
    }
    for email in ["user0@example.com", "user1@example.com"] {
        let signed_in = post_from(
            &app,
            ip,
            "/api/v1/auth/sign-in",
            json!({ "email": email, "password": PASSWORD }),
        )
        .await;
        assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    }

    let sign_up = post_from(
        &app,
        ip,
        "/api/v1/auth/sign-up",
        json!({ "email": "user2@example.com", "name": "Ada", "password": PASSWORD }),
    )
    .await;
    let sign_up_over_graphql = graphql_from(
        &app,
        ip,
        "mutation { signUp(input: { email: \"user3@example.com\", name: \"Ada\", \
         password: \"correct horse battery staple\" }) { userId } }",
        json!({}),
    )
    .await;
    let sign_in_over_graphql = graphql_from(
        &app,
        ip,
        SIGN_IN,
        json!({ "email": "user0@example.com", "password": PASSWORD }),
    )
    .await;

    assert_refused(&sign_up);
    assert_refused_over_graphql(&sign_up_over_graphql);
    assert_refused_over_graphql(&sign_in_over_graphql);
    let elsewhere = post_from(
        &app,
        "2001:db8::1",
        "/api/v1/auth/sign-in",
        json!({ "email": "user0@example.com", "password": PASSWORD }),
    )
    .await;
    assert_eq!(elsewhere.status, StatusCode::OK, "{elsewhere:?}");
}

const CHANGE_PASSWORD: &str = "mutation($input: ChangePasswordInput!) {
    changePassword(input: $input) { userId }
}";

/// Someone who got hold of a user's access token can guess the password
/// here, where a sign-in's limits would not count it.
#[tokio::test]
async fn a_user_who_gives_a_wrong_password_too_often_may_not_change_it() {
    // The defaults: 10 changes of a user's password in 15 minutes, from
    // anywhere.
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let uri = "/api/v1/auth/change-password";
    let new = Uuid::now_v7().to_string();
    let change = |current: &str| json!({ "currentPassword": current, "newPassword": new });
    for n in 0..10 {
        let headers = [
            (
                HeaderName::from_static(CLIENT_IP_HEADER),
                format!("198.51.100.{n}"),
            ),
            (
                header::AUTHORIZATION,
                format!("Bearer {}", ada.access_token),
            ),
        ];
        let body = Some(change("a wrong guess").to_string());
        let wrong = app.send_with(Method::POST, uri, body, &headers).await;
        assert_eq!(wrong.body["code"], "identity.wrong_password", "{wrong:?}");
    }

    let right = app.post_as(&ada, uri, change(PASSWORD)).await;
    let input = json!({ "input": change(PASSWORD) });
    let over_graphql = app.graphql_as(&ada, CHANGE_PASSWORD, input).await;

    assert_refused(&right);
    assert_refused_over_graphql(&over_graphql);
    let another = app.post_as(&bob, uri, change(PASSWORD)).await;
    assert_eq!(another.status, StatusCode::OK, "{another:?}");
    let signed_in = app.sign_in("ada@example.com", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "sign-ins count apart");
}

#[tokio::test]
async fn an_inbox_gets_only_so_many_links() {
    // The defaults: 3 reset links for an email, and 3 new verification
    // links for a user, in 15 minutes.
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let reset = || {
        app.post(
            "/api/v1/auth/request-password-reset",
            json!({ "email": "ada@example.com" }),
        )
    };
    for _ in 0..3 {
        assert_eq!(reset().await.status, StatusCode::ACCEPTED);
        assert_eq!(
            app.post_empty_as(&ada, "/api/v1/auth/resend-verification")
                .await
                .status,
            StatusCode::NO_CONTENT
        );
    }

    let reset_again = reset().await;
    let reset_over_graphql = app
        .graphql(
            "mutation { requestPasswordReset(email: \"ada@example.com\") }",
            json!({}),
        )
        .await;
    let resend_again = app
        .post_empty_as(&ada, "/api/v1/auth/resend-verification")
        .await;
    let resend_over_graphql = app
        .graphql_as(&ada, "mutation { resendEmailVerification }", json!({}))
        .await;

    assert_refused(&reset_again);
    assert_refused_over_graphql(&reset_over_graphql);
    assert_refused(&resend_again);
    assert_refused_over_graphql(&resend_over_graphql);
    let emails = app.emails().await;
    let subjects = |word: &str| {
        emails
            .iter()
            .filter(|email| email.subject().as_str().contains(word))
            .count()
    };
    assert_eq!(subjects("Reset your password"), 3, "{emails:?}");
    assert_eq!(
        subjects("Confirm your email address"),
        1 + 3,
        "sign-up's, and three more"
    );
}
