//! Which requests open their caller's window of read-your-writes (ADR
//! 0087): one that may write, over REST or as a GraphQL mutation, from a
//! signed-in caller, unless it is refused. The in-memory stores have no
//! replica, so no answer changes here: the tests ask the cache that keeps
//! the windows which are open. `tests/read_your_writes.rs` shows, on
//! Postgres, where the caller's reads go while theirs is.

use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use platform::{cache::MemoryCache, database::ReadYourWrites};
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
