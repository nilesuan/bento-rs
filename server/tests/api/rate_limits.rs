//! The limits on requests (ADR 0084), end to end: with a default limit set,
//! a caller past it gets 429 `request.too_many_requests` with `Retry-After`
//! and the `RateLimit` headers over REST, and the same status with a
//! `TOO_MANY_REQUESTS` error that carries `retryAfter` over GraphQL. A
//! signed-in caller counts by its id, an anonymous one, or one whose token
//! is refused or gives no account, by its address; a route may count apart,
//! and each limit of a route's own names a route there is; the probes, an
//! unknown path and a method that a route does not take are never counted;
//! and the limits on attempts (`attempts.rs`) count as before.

use std::time::Duration;

use axum::http::{HeaderName, Method, StatusCode, header};
use framework::{OPENAPI_PATH, RequestCounters, RouteLimit, TOO_MANY_REQUESTS};
use identity_api::{AUTHORIZE_PATH, METADATA_PATH};
use identity_infrastructure::testing::FakeProvider;
use platform::config::RequestLimitsConfig;
use serde_json::{Value, json};

use crate::{
    openapi,
    support::{CLIENT_IP_HEADER, PASSWORD, TestApp, TestResponse, TestUser, requiring},
};

const ADDRESS: &str = "203.0.113.7";
const ANOTHER_ADDRESS: &str = "203.0.113.8";

/// `per_principal` requests by each signed-in caller, and `per_address`
/// by anonymous callers from each address, in a minute.
fn limits(per_principal: u32, per_address: u32) -> RequestLimitsConfig {
    RequestLimitsConfig {
        window: Duration::from_secs(60),
        per_principal,
        per_address,
    }
}

fn from(ip: &str) -> [(HeaderName, String); 1] {
    [(HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned())]
}

/// GETs `uri` anonymously, from the address `ip`.
async fn get_from(app: &TestApp, uri: &str, ip: &str) -> TestResponse {
    app.send_with(Method::GET, uri, None, &from(ip)).await
}

/// Runs a GraphQL query anonymously, from the address `ip`, and returns
/// the whole response, whatever its status.
async fn graphql_from(app: &TestApp, query: &str, ip: &str) -> TestResponse {
    let body = json!({ "query": query }).to_string();
    app.send_with(Method::POST, "/graphql", Some(body), &from(ip))
        .await
}

/// Runs a GraphQL query as `user`, and returns the whole response.
async fn graphql_as(app: &TestApp, user: &TestUser, query: &str) -> TestResponse {
    let body = json!({ "query": query }).to_string();
    let authorization = format!("Bearer {}", user.access_token);
    app.send(Method::POST, "/graphql", Some(body), Some(&authorization))
        .await
}

fn header<'a>(response: &'a TestResponse, name: &str) -> Option<&'a str> {
    response
        .headers
        .get(name)
        .map(|value| value.to_str().expect("text"))
}

/// The seconds that `Retry-After` gives, which must be within the window.
fn retry_after(response: &TestResponse) -> u64 {
    let wait: u64 = header(response, "retry-after")
        .unwrap_or_else(|| panic!("no Retry-After: {response:?}"))
        .parse()
        .expect("whole seconds");
    assert!((1..=60).contains(&wait), "{wait}");
    wait
}

/// Checks that `response` is the refusal of a request past the limit of
/// `bucket`, which allows `max` requests in `window` seconds, and returns
/// the wait.
fn assert_refused(response: &TestResponse, bucket: &str, max: u32, window: u64) -> u64 {
    assert_eq!(
        response.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{response:?}"
    );
    let wait = retry_after(response);
    assert_eq!(
        header(response, "ratelimit-policy"),
        Some(format!(r#""{bucket}";q={max};w={window}"#).as_str())
    );
    assert_eq!(
        header(response, "ratelimit"),
        Some(format!(r#""{bucket}";a=0;w={wait}"#).as_str())
    );
    wait
}

/// Checks that a REST response is that refusal, in problem details.
fn assert_rest_refused(response: &TestResponse, bucket: &str, max: u32, window: u64) {
    assert_refused(response, bucket, max, window);
    assert_eq!(
        response.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(response.body["status"], 429);
    assert_eq!(response.body["code"], TOO_MANY_REQUESTS);
}

/// Checks that a GraphQL response is that refusal, in GraphQL's errors.
fn assert_graphql_refused(response: &TestResponse, max: u32) {
    let wait = assert_refused(response, "default", max, 60);
    // As every other answer of GraphQL's: a client may read one that is not
    // a 2xx by this type alone.
    assert_eq!(
        response.content_type.as_deref(),
        Some("application/graphql-response+json")
    );
    let errors = response.body["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 1, "{errors:?}");
    let extensions = &errors[0]["extensions"];
    assert_eq!(extensions["code"], "TOO_MANY_REQUESTS");
    assert_eq!(extensions["reason"], TOO_MANY_REQUESTS);
    assert_eq!(extensions["retryAfter"], json!(wait));
    assert!(response.body.get("data").is_none(), "{:?}", response.body);
}

#[tokio::test]
async fn past_the_default_limit_a_rest_request_is_refused_with_429_and_how_long_to_wait() {
    let app = TestApp::with_request_limits(limits(0, 3), Vec::new()).await;

    for _ in 0..3 {
        let enabled = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
        assert_eq!(enabled.status, StatusCode::OK, "{enabled:?}");
    }
    let refused = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;

    assert_rest_refused(&refused, "default", 3, 60);
    let again = get_from(&app, "/api/v1/users/me", ADDRESS).await;
    assert_rest_refused(&again, "default", 3, 60);
}

#[tokio::test]
async fn past_the_default_limit_graphql_answers_too_many_requests_with_retry_after() {
    let app = TestApp::with_request_limits(limits(0, 2), Vec::new()).await;

    let rest = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_eq!(rest.status, StatusCode::OK);
    let query = graphql_from(&app, "{ __typename }", ADDRESS).await;
    assert_eq!(query.status, StatusCode::OK, "{query:?}");
    let refused = graphql_from(&app, "{ __typename }", ADDRESS).await;

    assert_graphql_refused(&refused, 2);
}

#[tokio::test]
async fn anonymous_callers_count_by_address_and_signed_in_ones_by_principal() {
    let app = TestApp::with_request_limits(limits(2, 2), Vec::new()).await;
    // Signing up from no known address counts against nothing.
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;

    for _ in 0..2 {
        let me = app.get_as_from(&ada, "/api/v1/users/me", ADDRESS).await;
        assert_eq!(me.status, StatusCode::OK, "{me:?}");
    }
    let refused = app
        .get_as_from(&ada, "/api/v1/users/me", ANOTHER_ADDRESS)
        .await;
    assert_rest_refused(&refused, "default", 2, 60);
    let over_graphql = graphql_as(&app, &ada, "{ me { id } }").await;
    assert_graphql_refused(&over_graphql, 2);

    let bobs = app.get_as_from(&bob, "/api/v1/users/me", ADDRESS).await;
    assert_eq!(
        bobs.status,
        StatusCode::OK,
        "Bob counts on his own: {bobs:?}"
    );
    for _ in 0..2 {
        let anonymous = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
        assert_eq!(
            anonymous.status,
            StatusCode::OK,
            "the users' requests did not count against their address: {anonymous:?}"
        );
    }
    let anonymous = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_rest_refused(&anonymous, "default", 2, 60);
    let elsewhere = get_from(&app, "/api/v1/features/enabled", ANOTHER_ADDRESS).await;
    assert_eq!(elsewhere.status, StatusCode::OK, "{elsewhere:?}");
}

#[tokio::test]
async fn a_route_with_a_limit_of_its_own_counts_apart_from_the_default() {
    let own = RouteLimit {
        method: Method::GET,
        route: "/api/v1/features/enabled",
        per_principal: 0,
        per_address: 1,
        window: Duration::from_secs(30),
    };
    let app = TestApp::with_request_limits(limits(0, 3), vec![own]).await;

    let first = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_eq!(first.status, StatusCode::OK, "{first:?}");
    let refused = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_rest_refused(&refused, "GET /api/v1/features/enabled", 1, 30);

    for _ in 0..3 {
        let query = graphql_from(&app, "{ __typename }", ADDRESS).await;
        assert_eq!(
            query.status,
            StatusCode::OK,
            "the route's requests did not count against the default: {query:?}"
        );
    }
    assert_graphql_refused(&graphql_from(&app, "{ __typename }", ADDRESS).await, 3);
}

#[tokio::test]
async fn the_token_endpoint_answers_its_refusal_in_oauths_form() {
    let app = TestApp::with_request_limits(limits(0, 1), Vec::new()).await;
    let mut headers = from(ADDRESS).to_vec();
    headers.push((
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".to_owned(),
    ));
    let token = || {
        app.send_raw(
            Method::POST,
            "/api/v1/auth/token",
            "grant_type=client_credentials".into(),
            &headers,
        )
    };

    let first = token().await.json();
    assert_eq!(first.status, StatusCode::UNAUTHORIZED, "{first:?}");
    let refused = token().await.json();

    assert_refused(&refused, "default", 1, 60);
    assert_eq!(refused.body["error"], "temporarily_unavailable");
    assert_eq!(header(&refused, "cache-control"), Some("no-store"));
}

#[tokio::test]
async fn the_health_probes_are_never_limited() {
    let app = TestApp::with_request_limits(limits(1, 1), Vec::new()).await;

    for _ in 0..5 {
        for probe in ["/health/live", "/health/ready"] {
            let response = get_from(&app, probe, ADDRESS).await;
            assert_eq!(response.status, StatusCode::OK, "{probe}: {response:?}");
        }
    }
    let first = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_eq!(first.status, StatusCode::OK, "the probes counted nothing");
}

/// The limits in `limits` whose method and route are no route's, as the
/// OpenAPI document `document` lists them, or GraphQL's, the document's own,
/// or OAuth's, which it does not list: no request ever counts against those.
/// A route's `GET` answers `HEAD` too.
fn without_a_route(document: &Value, limits: &[RouteLimit]) -> Vec<String> {
    let mut routes: Vec<(String, String)> = openapi::operations(document)
        .into_iter()
        .map(|(path, method, _)| (method.to_uppercase(), path))
        .collect();
    for (method, path) in [
        ("GET", "/graphql"),
        ("POST", "/graphql"),
        ("GET", OPENAPI_PATH),
        ("GET", AUTHORIZE_PATH),
        ("GET", METADATA_PATH),
    ] {
        routes.push((method.to_owned(), path.to_owned()));
    }
    limits
        .iter()
        .filter(|limit| {
            let method = match limit.method.as_str() {
                "HEAD" => "GET",
                method => method,
            };
            !routes
                .iter()
                .any(|(own, path)| own == method && path == limit.route)
        })
        .map(|limit| format!("{} {}", limit.method, limit.route))
        .collect()
}

#[tokio::test]
async fn each_limit_of_a_routes_own_names_a_route() {
    let document = openapi::document().await;
    let limit = |method: Method, route: &'static str| RouteLimit {
        method,
        route,
        per_principal: 1,
        per_address: 1,
        window: Duration::from_secs(60),
    };

    let none = Vec::<String>::new();
    assert_eq!(
        without_a_route(&document, server::program().route_limits()),
        none,
        "`Bento::route_limits` in server/src/lib.rs names no route here, so nothing would \
         count against its limits: write the method and the route as the router declares them"
    );
    let named = [
        limit(Method::POST, "/api/v1/files"),
        limit(Method::GET, "/api/v1/orders/{id}"),
        limit(Method::HEAD, "/api/v1/orders/{id}"),
        limit(Method::POST, "/graphql"),
        limit(Method::GET, OPENAPI_PATH),
        limit(Method::GET, AUTHORIZE_PATH),
        limit(Method::GET, METADATA_PATH),
    ];
    assert_eq!(without_a_route(&document, &named), none);
    let mistaken = [
        limit(Method::POST, "/api/v1/files/"),
        limit(Method::PATCH, "/api/v1/files"),
        limit(Method::GET, "/api/v1/orders/{order}"),
        limit(
            Method::GET,
            "/api/v1/orders/01a29dc2-0000-7000-8000-000000000000",
        ),
        limit(Method::GET, "/health/live"),
    ];
    assert_eq!(
        without_a_route(&document, &mistaken).len(),
        mistaken.len(),
        "a slash too many, another method, another name of the parameter, a request's own \
         path, and a probe, which is never counted"
    );
}

#[tokio::test]
async fn a_path_or_a_method_that_no_route_takes_is_never_counted() {
    let app = TestApp::with_request_limits(limits(1, 1), Vec::new()).await;
    let neither_is_counted = || async {
        let unknown = get_from(&app, "/api/v1/nowhere", ADDRESS).await;
        assert_eq!(unknown.status, StatusCode::NOT_FOUND, "{unknown:?}");
        // GraphiQL is off, so the route takes POST alone.
        let method = get_from(&app, "/graphql", ADDRESS).await;
        assert_eq!(method.status, StatusCode::METHOD_NOT_ALLOWED, "{method:?}");
    };

    for _ in 0..3 {
        neither_is_counted().await;
    }
    let first = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_eq!(first.status, StatusCode::OK, "{first:?}");
    let refused = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_rest_refused(&refused, "default", 1, 60);
    // Nor does the limit change what they answer.
    neither_is_counted().await;
}

#[tokio::test]
async fn a_request_whose_token_is_refused_counts_against_its_address() {
    let app = TestApp::with_request_limits(limits(1, 2), Vec::new()).await;

    // Another token each time, which none was given: no count of its own.
    for guess in ["one", "two"] {
        let mut headers = from(ADDRESS).to_vec();
        headers.push((header::AUTHORIZATION, format!("Bearer {guess}")));
        let me = app
            .send_with(Method::GET, "/api/v1/users/me", None, &headers)
            .await;
        assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
    }

    let anonymous = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_rest_refused(&anonymous, "default", 2, 60);
}

/// Whoever may sign up with the identity provider can have such a token, and
/// each request with one costs at least the check of its signature.
#[tokio::test]
async fn a_caller_whose_good_token_gives_no_account_counts_against_its_address() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider_and_request_limits(
        requiring(&provider, "tenant", "employees"),
        limits(1, 2),
    )
    .await;
    let mut claims = provider.claims("bob");
    claims["tenant"] = json!("employees");
    claims["email_verified"] = json!(false);
    let bob = TestUser::with_token("bob@example.com", provider.sign(&claims));
    let eve = TestUser::with_token("eve@example.com", provider.token("eve"));
    let me_from = async |caller, ip| app.get_as_from(caller, "/api/v1/users/me", ip).await;

    for (caller, code) in [
        (&bob, "identity.email_unverified"),
        (&eve, "identity.account_not_allowed"),
    ] {
        let me = me_from(caller, ADDRESS).await;
        assert_eq!(me.status, StatusCode::FORBIDDEN, "{me:?}");
        assert_eq!(me.body["code"], code);
    }
    for caller in [&bob, &eve] {
        assert_rest_refused(&me_from(caller, ADDRESS).await, "default", 2, 60);
    }

    // It is the address's count, its anonymous callers' too, and no other's.
    let anonymous = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_rest_refused(&anonymous, "default", 2, 60);
    for caller in [&bob, &eve] {
        let elsewhere = me_from(caller, ANOTHER_ADDRESS).await;
        assert_eq!(elsewhere.status, StatusCode::FORBIDDEN, "{elsewhere:?}");
    }
}

#[tokio::test]
async fn apps_that_share_a_store_share_one_count() {
    let store = RequestCounters::in_memory();
    let one =
        TestApp::with_request_limits_counted_by(limits(0, 2), Vec::new(), store.clone()).await;
    let other = TestApp::with_request_limits_counted_by(limits(0, 2), Vec::new(), store).await;

    assert_eq!(
        get_from(&one, "/api/v1/features/enabled", ADDRESS)
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(
        get_from(&other, "/api/v1/features/enabled", ADDRESS)
            .await
            .status,
        StatusCode::OK
    );

    let refused = get_from(&one, "/api/v1/features/enabled", ADDRESS).await;
    assert_rest_refused(&refused, "default", 2, 60);
}

#[tokio::test]
async fn the_limits_on_attempts_count_as_before() {
    let app = TestApp::with_request_limits(limits(100, 100), Vec::new()).await;
    app.sign_up("ada@example.com").await;
    let sign_in = |password: &'static str| {
        let body = json!({ "email": "ada@example.com", "password": password }).to_string();
        let app = &app;
        async move {
            app.send_with(
                Method::POST,
                "/api/v1/auth/sign-in",
                Some(body),
                &from(ADDRESS),
            )
            .await
        }
    };

    // Ten sign-ins at one email in 15 minutes, by default (ADR 0038).
    for _ in 0..9 {
        let wrong = sign_in("hunter2").await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "{wrong:?}");
    }
    let right = sign_in(PASSWORD).await;
    assert_eq!(right.status, StatusCode::OK, "{right:?}");
    let refused = sign_in(PASSWORD).await;

    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{refused:?}");
    assert_eq!(refused.body["code"], "identity.too_many_attempts");
    assert!(header(&refused, header::RETRY_AFTER.as_str()).is_some());
    assert!(
        header(&refused, "ratelimit-policy").is_none(),
        "the attempts' refusal is the identity module's own"
    );
    let still = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
    assert_eq!(still.status, StatusCode::OK, "{still:?}");
}

#[tokio::test]
async fn without_a_limit_set_nothing_is_counted() {
    let app = TestApp::in_memory().await;

    for _ in 0..50 {
        let response = get_from(&app, "/api/v1/features/enabled", ADDRESS).await;
        assert_eq!(response.status, StatusCode::OK);
        assert!(header(&response, "ratelimit-policy").is_none());
    }
    let body: Value = graphql_from(&app, "{ __typename }", ADDRESS).await.body;
    assert_eq!(body["data"]["__typename"], "Query");
}
