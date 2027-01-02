//! The hosts that the server answers for: with `APP_ALLOWED_HOSTS` set, a
//! request for any other is refused before anything else runs, the probes'
//! alone excepted.

use axum::http::{Method, StatusCode, header};
use serde_json::json;

use crate::support::{PASSWORD, TestApp, TestResponse};

/// A route that answers 401 to a request without a token, once it is past
/// the check.
const ME: &str = "/api/v1/users/me";

/// `GET uri`, with a `Host` header for each of `hosts`.
async fn get(app: &TestApp, uri: &str, hosts: &[&str]) -> TestResponse {
    let hosts: Vec<_> = hosts
        .iter()
        .map(|&host| (header::HOST, host.to_owned()))
        .collect();
    app.send_with(Method::GET, uri, None, &hosts).await
}

fn assert_refused(response: &TestResponse, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{response:?}");
    assert_eq!(
        response.content_type.as_deref(),
        Some("application/problem+json"),
        "{response:?}"
    );
    assert_eq!(response.body["code"], code, "{response:?}");
    assert!(
        response.headers.contains_key("x-request-id"),
        "{response:?}"
    );
}

fn assert_unknown(response: &TestResponse) {
    assert_refused(
        response,
        StatusCode::MISDIRECTED_REQUEST,
        "request.unknown_host",
    );
}

#[tokio::test]
async fn without_a_list_a_request_for_any_host_is_answered() {
    let app = TestApp::in_memory().await;

    for hosts in [
        &["api.example.com"][..],
        &["evil.example"],
        &["not a host"],
        &[],
        &["api.example.com", "evil.example"],
    ] {
        let response = get(&app, ME, hosts).await;

        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{hosts:?}");
    }
}

#[tokio::test]
async fn with_a_list_only_its_hosts_are_answered() {
    let app = TestApp::with_allowed_hosts(&["api.example.com", "*.example.org"]).await;

    for host in ["api.example.com", "API.example.com:8443", "eu.example.org"] {
        let response = get(&app, ME, &[host]).await;

        assert_eq!(response.status, StatusCode::UNAUTHORIZED, "{host}");
    }
    for host in [
        "evil.example",
        "example.com",
        "example.org",
        "10.0.0.7:8080",
    ] {
        let response = get(&app, ME, &[host]).await;

        assert_unknown(&response);
        let answer = format!("{response:?}");
        for named in [host, "api.example.com"] {
            assert!(!answer.contains(named), "it names {named}: {answer}");
        }
    }
}

#[tokio::test]
async fn whatever_a_request_asks_for_another_host_is_refused_but_a_probe() {
    let app = TestApp::with_allowed_hosts(&["api.example.com"]).await;
    let other = [(header::HOST, "evil.example".to_owned())];

    for (method, uri, body) in [
        (Method::GET, "/api/v1/orders", None),
        (
            Method::POST,
            "/graphql",
            Some(r#"{"query":"{__typename}"}"#),
        ),
        (Method::GET, "/oauth/authorize", None),
        (Method::GET, "/.well-known/oauth-authorization-server", None),
        // No route has the path, or takes the method.
        (Method::GET, "/", None),
        (Method::GET, "/health", None),
        (Method::DELETE, "/api/v1/orders", None),
    ] {
        let body = body.map(str::to_owned);
        let response = app.send_with(method, uri, body, &other).await;

        assert_unknown(&response);
    }
    for probe in ["/health/live", "/health/ready"] {
        for hosts in [&["evil.example"][..], &["10.0.0.7:8080"], &[]] {
            let response = get(&app, probe, hosts).await;

            assert_eq!(response.status, StatusCode::OK, "{probe}: {hosts:?}");
        }
    }
}

#[tokio::test]
async fn a_request_that_does_not_name_one_host_is_refused() {
    let app = TestApp::with_allowed_hosts(&["api.example.com"]).await;

    for hosts in [
        &[][..],
        &[""],
        &["api.example.com", "api.example.com"],
        &["api.example.com, evil.example"],
        &["ada@api.example.com"],
    ] {
        let response = get(&app, ME, hosts).await;

        assert_refused(&response, StatusCode::BAD_REQUEST, "request.invalid_host");
    }
}

/// `GET http://api.example.com/… HTTP/1.1`, as to a proxy: HTTP goes by that
/// address, and a handler may go by the header.
#[tokio::test]
async fn the_host_in_a_requests_own_address_has_to_be_listed_too() {
    let app = TestApp::with_allowed_hosts(&["api.example.com"]).await;
    let at = |host: &str| format!("http://{host}{ME}");

    let listed = get(&app, &at("api.example.com:8080"), &["api.example.com"]).await;
    let other = get(&app, &at("evil.example"), &["api.example.com"]).await;
    let other_header = get(&app, &at("api.example.com"), &["evil.example"]).await;
    let with_a_user = get(&app, &at("ada@api.example.com"), &["api.example.com"]).await;

    assert_eq!(listed.status, StatusCode::UNAUTHORIZED, "{listed:?}");
    assert_unknown(&other);
    assert_unknown(&other_header);
    assert_refused(
        &with_a_user,
        StatusCode::BAD_REQUEST,
        "request.invalid_host",
    );
}

#[tokio::test]
async fn a_refused_request_does_nothing() {
    let app = TestApp::with_allowed_hosts(&["api.example.com"]).await;
    let sign_up = async |host: &str| {
        let body = json!({ "email": "ada@example.com", "name": "Ada", "password": PASSWORD });
        let headers = [(header::HOST, host.to_owned())];
        app.send_with(
            Method::POST,
            "/api/v1/auth/sign-up",
            Some(body.to_string()),
            &headers,
        )
        .await
    };

    let refused = sign_up("evil.example").await;
    let made = sign_up("api.example.com").await;

    assert_unknown(&refused);
    // Not 409 `users.email_taken`: the first made no account.
    assert_eq!(made.status, StatusCode::CREATED, "{made:?}");
}

/// A proxy's own headers name no host that counts: anyone can send them.
#[tokio::test]
async fn no_other_header_stands_in_for_the_host() {
    let app = TestApp::with_allowed_hosts(&["api.example.com"]).await;

    for (name, value) in [
        ("x-forwarded-host", "api.example.com"),
        ("forwarded", "host=api.example.com"),
        ("x-original-host", "api.example.com"),
    ] {
        let headers = [
            (header::HOST, "evil.example".to_owned()),
            (name.parse().expect("a name"), value.to_owned()),
        ];
        let response = app.send_with(Method::GET, ME, None, &headers).await;

        assert_unknown(&response);
    }
}

#[tokio::test]
async fn a_web_app_on_an_allowed_origin_reads_the_refusal() {
    const APP: &str = "https://app.example.com";
    let app = TestApp::with_allowed_hosts_and_cors(&["api.example.com"], &[APP]).await;
    let headers = [
        (header::HOST, "evil.example".to_owned()),
        (header::ORIGIN, APP.to_owned()),
    ];

    let response = app.send_with(Method::GET, ME, None, &headers).await;

    assert_unknown(&response);
    assert_eq!(
        response.headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
        Some(&APP.parse().expect("a value")),
        "{response:?}"
    );
}
