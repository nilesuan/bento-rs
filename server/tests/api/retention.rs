//! Retention, end to end: what the modules keep is deleted once its
//! retention period has passed, and not before (ADR 0039).

use axum::http::StatusCode;
use files_domain::jobs::{DELETE_CONTENT, ERASE_OWNER_FILES, ERASE_OWNER_FILES_UNTIL};
use framework::Swept;
use identity_application::DeletedTokens;
use kernel::{NewJob, TimeDelta};
use serde_json::json;
use users_domain::jobs::ERASE_USER_DATA;

use crate::{
    connected_apps::connect,
    support::{PASSWORD, TestApp, TestUser},
};

#[tokio::test]
async fn the_sweep_deletes_each_kind_of_row_once_its_retention_period_has_passed() {
    let app = TestApp::with_apps().await;
    // Each signs up: a session, a link to confirm the address, its email.
    app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    assert_eq!(app.emails().await.len(), 2, "both emails sent");
    // One lets an app in, which gets a code and exchanges it.
    connect(&app, &ada).await;
    let doomed = NewJob::new(DELETE_CONTENT, &json!({ "key": "../etc" })).expect("a payload");
    app.enqueue(doomed).await;
    assert_eq!(app.run_jobs().await, 1, "it dies of its first try");

    assert_eq!(app.sweep().await, Swept::default(), "nothing is old enough");
    // Each sweep queues the job that looks for contents that no file has. It
    // is unique, and no worker runs here, so its key has expired by the next.
    let unique_keys = 1;

    // The links expired after 48 hours, the app's code after a minute, and
    // the emails went at once: each is kept 30 days.
    app.advance(TimeDelta::days(33));
    assert_eq!(
        app.sweep().await,
        Swept {
            tokens: DeletedTokens {
                link_tokens: 2,
                refresh_tokens: 1,
                ..DeletedTokens::default()
            },
            notifications: 2,
            unique_keys,
            ..Swept::default()
        }
    );

    // The sessions, and the app's connection, expired after 30 days, unused,
    // and are kept 30 more.
    app.advance(TimeDelta::days(28));
    assert_eq!(
        app.sweep().await,
        Swept {
            tokens: DeletedTokens {
                refresh_tokens: 3,
                connected_apps: 1,
                ..DeletedTokens::default()
            },
            unique_keys,
            ..Swept::default()
        }
    );

    // A dead job waits 90 days for an admin.
    app.advance(TimeDelta::days(30));
    assert_eq!(
        app.sweep().await,
        Swept {
            dead_jobs: 1,
            unique_keys,
            ..Swept::default()
        }
    );
    let signed_in = app.sign_in("admin@example.com", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    let token = signed_in.body["accessToken"].as_str().expect("a token");
    let admin = TestUser::with_token("admin@example.com", token.to_owned());
    let dead = app.get_as(&admin, "/api/v1/jobs/dead").await;
    assert_eq!(dead.status, StatusCode::OK, "{dead:?}");
    assert_eq!(dead.body["items"], json!([]));
}

#[tokio::test]
async fn a_dead_erasure_waits_for_an_admin_however_long() {
    let app = TestApp::in_memory().await;
    app.admin("admin@example.com").await;
    // Jobs that can never succeed die of their first try, where an
    // erasure that a module keeps failing dies of its last.
    for job in [
        NewJob::new(ERASE_USER_DATA, &json!({})),
        NewJob::new(ERASE_OWNER_FILES_UNTIL, &json!({})),
        NewJob::new(ERASE_OWNER_FILES, &json!({})),
        NewJob::new(DELETE_CONTENT, &json!({ "key": "../etc" })),
    ] {
        app.enqueue(job.expect("a payload")).await;
    }
    assert_eq!(app.run_jobs().await, 4, "each dies of its first try");

    app.advance(TimeDelta::days(3650));
    assert_eq!(app.sweep().await.dead_jobs, 1, "only the content's");

    let signed_in = app.sign_in("admin@example.com", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    let token = signed_in.body["accessToken"].as_str().expect("a token");
    let admin = TestUser::with_token("admin@example.com", token.to_owned());
    let dead = app.get_as(&admin, "/api/v1/jobs/dead").await;
    assert_eq!(dead.status, StatusCode::OK, "{dead:?}");
    let mut kinds: Vec<&str> = dead.body["items"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|job| job["kind"].as_str().expect("a kind"))
        .collect();
    kinds.sort_unstable();
    assert_eq!(
        kinds,
        [
            "files:EraseOwnerFiles",
            "files:EraseOwnerFilesUntil",
            "users:EraseUserData"
        ],
        "each is all that is left to finish an erasure"
    );
}
