//! CORS: a web app on another origin calls the API from a browser, only
//! when `APP_CORS_ALLOWED_ORIGINS` lists its origin.

use axum::{
    body::Body,
    http::{HeaderName, Method, StatusCode, header},
};

use crate::support::{RawResponse, TestApp, TestUser};

const APP: &str = "https://app.example.com";

/// What a browser asks before it sends `method` to `uri` from `origin`,
/// with an access token and, for a write, JSON. It carries no token.
async fn preflight(app: &TestApp, origin: &str, method: Method, uri: &str) -> RawResponse {
    let headers = [
        (header::ORIGIN, origin.to_owned()),
        (header::ACCESS_CONTROL_REQUEST_METHOD, method.to_string()),
        (
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "authorization,content-type".to_owned(),
        ),
    ];
    app.send_raw(Method::OPTIONS, uri, Body::empty(), &headers)
        .await
}

/// A GET from a web app on `origin`, as `user`.
async fn get_from(app: &TestApp, origin: &str, uri: &str, user: &TestUser) -> RawResponse {
    let headers = [
        (header::ORIGIN, origin.to_owned()),
        (
            header::AUTHORIZATION,
            format!("Bearer {}", user.access_token),
        ),
    ];
    app.send_raw(Method::GET, uri, Body::empty(), &headers)
        .await
}

fn header<'a>(response: &'a RawResponse, name: &HeaderName) -> Option<&'a str> {
    response
        .headers
        .get(name)
        .map(|value| value.to_str().expect("a visible header"))
}

/// The names in a header that lists them, in lowercase.
fn names(response: &RawResponse, name: &HeaderName) -> Vec<String> {
    header(response, name)
        .unwrap_or_default()
        .split(',')
        .map(|name| name.trim().to_ascii_lowercase())
        .filter(|name| !name.is_empty())
        .collect()
}

#[tokio::test]
async fn a_listed_origin_is_allowed_without_a_token() {
    let app = TestApp::with_cors(&[APP, "http://localhost:3000"]).await;

    for (method, uri) in [
        (Method::GET, "/api/v1/users/me"),
        (Method::POST, "/api/v1/orders"),
        (
            Method::DELETE,
            "/api/v1/files/00000000-0000-0000-0000-000000000000",
        ),
        (Method::POST, "/graphql"),
    ] {
        let response = preflight(&app, APP, method.clone(), uri).await;

        assert!(response.status.is_success(), "{method} {uri}: {response:?}");
        assert_eq!(
            header(&response, &header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(APP)
        );
        assert!(
            names(&response, &header::ACCESS_CONTROL_ALLOW_METHODS)
                .contains(&method.as_str().to_ascii_lowercase()),
            "{response:?}"
        );
        let allowed = names(&response, &header::ACCESS_CONTROL_ALLOW_HEADERS);
        assert!(allowed.contains(&"authorization".to_owned()), "{allowed:?}");
        assert!(allowed.contains(&"content-type".to_owned()), "{allowed:?}");
        assert_eq!(
            header(&response, &header::ACCESS_CONTROL_ALLOW_CREDENTIALS),
            None,
            "the API reads no cookie"
        );
        assert_eq!(
            header(&response, &header::ACCESS_CONTROL_MAX_AGE),
            Some("3600")
        );
        assert!(response.headers.contains_key("x-request-id"));
    }
    let other_listed = preflight(&app, "http://localhost:3000", Method::GET, "/graphql").await;
    assert_eq!(
        header(&other_listed, &header::ACCESS_CONTROL_ALLOW_ORIGIN),
        Some("http://localhost:3000")
    );
}

#[tokio::test]
async fn a_listed_origin_reads_the_answers_and_the_headers_it_needs() {
    let app = TestApp::with_cors(&[APP]).await;
    let ada = app.sign_up("ada@example.com").await;
    let refused = TestUser::with_token("ada@example.com", "not a token".to_owned());

    let me = get_from(&app, APP, "/api/v1/users/me", &ada).await;
    let anonymous = get_from(&app, APP, "/api/v1/users/me", &refused).await;

    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    for response in [&me, &anonymous] {
        assert_eq!(
            header(response, &header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(APP),
            "{response:?}"
        );
        let exposed = names(response, &header::ACCESS_CONTROL_EXPOSE_HEADERS);
        for name in [
            "www-authenticate",
            "x-request-id",
            "content-disposition",
            "ratelimit-policy",
            "ratelimit",
        ] {
            assert!(exposed.contains(&name.to_owned()), "{name}: {exposed:?}");
        }
        assert!(names(response, &header::VARY).contains(&"origin".to_owned()));
    }
    assert_eq!(
        header(&anonymous, &header::WWW_AUTHENTICATE),
        Some(r#"Bearer error="invalid_token""#)
    );
}

#[tokio::test]
async fn another_origin_is_refused() {
    let app = TestApp::with_cors(&[APP]).await;
    let ada = app.sign_up("ada@example.com").await;

    for origin in [
        "https://evil.example",
        "http://app.example.com",
        "https://app.example.com:8443",
    ] {
        let asked = preflight(&app, origin, Method::GET, "/api/v1/users/me").await;
        let called = get_from(&app, origin, "/api/v1/users/me", &ada).await;

        for response in [&asked, &called] {
            assert_eq!(
                header(response, &header::ACCESS_CONTROL_ALLOW_ORIGIN),
                None,
                "{origin}: {response:?}"
            );
        }
    }
}

#[tokio::test]
async fn without_origins_there_is_no_cors() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let asked = preflight(&app, APP, Method::GET, "/api/v1/users/me").await;
    let called = get_from(&app, APP, "/api/v1/users/me", &ada).await;

    assert_eq!(asked.status, StatusCode::METHOD_NOT_ALLOWED, "{asked:?}");
    assert_eq!(called.status, StatusCode::OK);
    for response in [&asked, &called] {
        for name in [
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            header::ACCESS_CONTROL_ALLOW_METHODS,
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
        ] {
            assert_eq!(header(response, &name), None, "{name}: {response:?}");
        }
    }
}

#[tokio::test]
async fn a_listed_origin_can_read_retry_after_on_a_rate_limit_refusal() {
    let app = TestApp::with_cors(&[APP]).await;
    let uri = "/api/v1/auth/request-password-reset";
    let headers = [
        (header::ORIGIN, APP.to_owned()),
        (header::CONTENT_TYPE, "application/json".to_owned()),
    ];
    for status in [StatusCode::ACCEPTED; 3]
        .into_iter()
        .chain([StatusCode::TOO_MANY_REQUESTS])
    {
        let body = Body::from(r#"{"email":"ada@example.com"}"#);
        let response = app.send_raw(Method::POST, uri, body, &headers).await;
        assert_eq!(response.status, status, "{response:?}");
        if status == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(
                header(&response, &header::ACCESS_CONTROL_ALLOW_ORIGIN),
                Some(APP)
            );
            assert!(header(&response, &header::RETRY_AFTER).is_some());
            assert!(
                names(&response, &header::ACCESS_CONTROL_EXPOSE_HEADERS)
                    .contains(&"retry-after".to_owned())
            );
        }
    }
}
