//! Which requests open their caller's window of read-your-writes (ADR
//! 0087): one that may write, over REST or as a GraphQL mutation, from a
//! signed-in caller, unless it is refused; and that one past a limit on
//! requests asks about none. The in-memory stores have no replica, so no
//! answer changes here: the tests ask the cache that keeps the windows
//! which are open. `tests/read_your_writes.rs` shows, on Postgres, where
//! the caller's reads go while theirs is.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::http::StatusCode;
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
