//! Which requests open their caller's window of read-your-writes (ADR
//! 0087): one that may write, over REST or as a GraphQL mutation, from a
//! signed-in caller, unless it is refused, and also when it runs out of
//! time; that one past a limit on requests asks about none; and that a
//! cache that takes its time to keep a window fails no write. The in-memory
//! stores have no replica, so no answer changes here: the tests ask the
//! cache that keeps the windows which are open. `tests/read_your_writes.rs`
//! shows, on Postgres, where the caller's reads go while theirs is.

use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    body::{Body, Bytes},
    http::{Method, StatusCode, header},
};
use http_body_util::Channel;
use kernel::AppError;
use platform::{
    cache::{Cache, MemoryCache},
    config::RequestLimitsConfig,
    database::ReadYourWrites,
};
use serde_json::json;

use crate::{service_accounts, support::TestApp};

/// Windows long enough to outlast any test.
fn windows() -> ReadYourWrites {
    ReadYourWrites::new(Arc::new(MemoryCache::default()), Duration::from_secs(60))
}

#[tokio::test]
async fn a_write_over_rest_opens_its_callers_window_and_a_read_does_not() {
    let windows = windows();
    let app = TestApp::with_read_your_writes(windows.clone()).await;
    let ada = app.sign_up("ada@example.com").await;
    let grace = app.sign_up("grace@example.com").await;

    let listed = app.get_as(&ada, "/api/v1/orders").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    assert!(
        !windows.must_read_writer(ada.uuid()).await,
        "a read opens no window"
    );

    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 1500 }))
        .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
    assert!(
        windows.must_read_writer(ada.uuid()).await,
        "the write opens the window of the caller who made it"
    );
    assert!(
        !windows.must_read_writer(grace.uuid()).await,
        "and no one else's"
    );
}

#[tokio::test]
async fn a_service_accounts_write_opens_its_own_window() {
    let windows = windows();
    let app = TestApp::with_read_your_writes(windows.clone()).await;
    let admin = app.admin("admin@example.com").await;
    let account = service_accounts::create(&app, &admin, "billing-worker").await;
    // Buying a token is anonymous: its caller is not signed in until it
    // answers.
    let worker = service_accounts::signed_in(&app, &account.id, &account.client_secret).await;
    assert!(
        !windows.must_read_writer(worker.uuid()).await,
        "not before it writes"
    );

    // It rotates its own secrets, as the `service` role lets it.
    let rotated = app
        .post_as(
            &worker,
            &format!("/api/v1/service-accounts/{}/secrets", account.id),
            json!({}),
        )
        .await;
    assert_eq!(rotated.status, StatusCode::CREATED, "{rotated:?}");
    assert!(
        windows.must_read_writer(worker.uuid()).await,
        "the write opens the window under the service account's own id"
    );
}

#[tokio::test]
async fn an_anonymous_or_refused_write_opens_no_window() {
    let windows = windows();
    let app = TestApp::with_read_your_writes(windows.clone()).await;

    // Signing up writes, but its caller is anonymous until it answers.
    let ada = app.sign_up("ada@example.com").await;
    assert!(!windows.must_read_writer(ada.uuid()).await, "anonymous");

    let refused = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 0 }))
        .await;
    assert_eq!(
        refused.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{refused:?}"
    );
    let unknown = app.post_empty_as(&ada, "/api/v1/nowhere").await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND, "{unknown:?}");
    assert!(
        !windows.must_read_writer(ada.uuid()).await,
        "a refused write writes nothing"
    );
}

#[tokio::test]
async fn a_graphql_mutation_opens_its_callers_window_and_a_query_does_not() {
    let windows = windows();
    let app = TestApp::with_read_your_writes(windows.clone()).await;
    let ada = app.sign_up("ada@example.com").await;

    let listed = app
        .graphql_as(&ada, "{ orders { nodes { id } } }", json!({}))
        .await;
    assert!(listed["errors"].is_null(), "{listed}");
    assert!(
        !windows.must_read_writer(ada.uuid()).await,
        "a query comes in a POST, and opens no window"
    );

    let placed = app
        .graphql_as(
            &ada,
            "mutation { placeOrder(input: { totalCents: 1500 }) { id } }",
            json!({}),
        )
        .await;
    assert!(placed["errors"].is_null(), "{placed}");
    assert!(windows.must_read_writer(ada.uuid()).await);
}

/// A cache that counts how often it is asked for an entry.
#[derive(Default)]
struct Asked {
    gets: AtomicU32,
    entries: MemoryCache,
}

#[async_trait]
impl Cache for Asked {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        self.gets.fetch_add(1, Ordering::Relaxed);
        self.entries.get(key).await
    }

    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
        self.entries.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        self.entries.delete(key).await
    }
}

#[tokio::test]
async fn a_request_past_a_limit_on_requests_asks_about_no_window_and_opens_none() {
    let cache = Arc::new(Asked::default());
    let windows = ReadYourWrites::new(cache.clone(), Duration::from_secs(60));
    let one_a_minute = RequestLimitsConfig {
        window: Duration::from_secs(60),
        per_principal: 1,
        per_address: 0,
    };
    let app =
        TestApp::with_read_your_writes_and_request_limits(windows.clone(), one_a_minute).await;
    let ada = app.sign_up("ada@example.com").await;

    let listed = app.get_as(&ada, "/api/v1/orders").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    assert_eq!(cache.gets.load(Ordering::Relaxed), 1, "her window");

    let read = app.get_as(&ada, "/api/v1/orders").await;
    let write = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 1500 }))
        .await;
    for refused in [read, write] {
        assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{refused:?}");
    }
    assert_eq!(
        cache.gets.load(Ordering::Relaxed),
        1,
        "a refused request costs the cache nothing"
    );
    assert!(!windows.must_read_writer(ada.uuid()).await);
}

/// A cache that takes a minute to keep an entry, longer than the app lets a
/// request run.
#[derive(Default)]
struct Slow(MemoryCache);

#[async_trait]
impl Cache for Slow {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        self.0.get(key).await
    }

    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
        tokio::time::sleep(Duration::from_secs(60)).await;
        self.0.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        self.0.delete(key).await
    }
}

/// Else the client, told that it ran out of time, might write again.
#[tokio::test]
async fn a_cache_that_takes_its_time_turns_no_saved_write_into_a_timeout() {
    let windows = ReadYourWrites::new(Arc::new(Slow::default()), Duration::from_secs(60));
    let app = TestApp::with_read_your_writes(windows.clone()).await;
    let ada = app.sign_up("ada@example.com").await;
    let grace = app.sign_up("grace@example.com").await;

    // From here on, time passes as soon as everything waits for it.
    tokio::time::pause();
    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 1500 }))
        .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
    assert!(windows.must_read_writer(ada.uuid()).await, "it was awaited");

    let placed = app
        .graphql_as(
            &grace,
            "mutation { placeOrder(input: { totalCents: 1500 }) { id } }",
            json!({}),
        )
        .await;
    assert!(placed["data"]["placeOrder"]["id"].is_string(), "{placed}");
    assert!(windows.must_read_writer(grace.uuid()).await);
}

/// It may have written before then, and its client is about to look.
#[tokio::test]
async fn a_write_that_runs_out_of_time_opens_its_callers_window() {
    let windows = windows();
    let app = TestApp::with_read_your_writes(windows.clone()).await;
    let ada = app.sign_up("ada@example.com").await;
    let grace = app.sign_up("grace@example.com").await;

    tokio::time::pause();
    for (caller, uri, opens, why) in [
        (&ada, "/api/v1/orders", true, "it may write"),
        (&grace, "/graphql", false, "nothing said that it writes"),
    ] {
        // A body that never ends: the handler waits for it until the time
        // is up.
        let (_still_sending, body) = Channel::<Bytes, Infallible>::new(1);
        let headers = [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (
                header::AUTHORIZATION,
                format!("Bearer {}", caller.access_token),
            ),
        ];
        let response = app
            .send_raw(Method::POST, uri, Body::new(body), &headers)
            .await
            .json();
        assert_eq!(
            response.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{response:?}"
        );
        assert_eq!(
            windows.must_read_writer(caller.uuid()).await,
            opens,
            "{why}"
        );
    }
}
