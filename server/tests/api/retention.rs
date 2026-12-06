//! Retention, end to end: what the modules keep is deleted once its
//! retention period has passed, and not before (ADR 0039).

use axum::http::StatusCode;
use chrono::TimeDelta;
use files_domain::jobs::DELETE_CONTENT;
use identity_application::DeletedTokens;
use kernel::NewJob;
use serde_json::json;
use server::Swept;

use crate::support::{PASSWORD, TestApp, TestUser};

#[tokio::test]
async fn the_sweep_deletes_each_kind_of_row_once_its_retention_period_has_passed() {
    let app = TestApp::in_memory().await;
    // Each signs up: a session, a link to confirm the address, its email.
    app.admin("admin@example.com").await;
    app.sign_up("ada@example.com").await;
    assert_eq!(app.emails().await.len(), 2, "both emails sent");
    let doomed = NewJob::new(DELETE_CONTENT, &json!({ "key": "../etc" })).expect("a payload");
    app.enqueue(doomed).await;
    assert_eq!(app.run_jobs().await, 1, "it dies of its first try");

    assert_eq!(app.sweep().await, Swept::default(), "nothing is old enough");

    // The links expired after 48 hours and the emails went at once: both
    // are kept 30 days.
    app.advance(TimeDelta::days(33));
    assert_eq!(
        app.sweep().await,
        Swept {
            tokens: DeletedTokens {
                link_tokens: 2,
                ..DeletedTokens::default()
            },
            notifications: 2,
            ..Swept::default()
        }
    );

    // The sessions expired after 30 days, unused, and are kept 30 more.
    app.advance(TimeDelta::days(28));
    assert_eq!(
        app.sweep().await,
        Swept {
            tokens: DeletedTokens {
                refresh_tokens: 2,
                ..DeletedTokens::default()
            },
            ..Swept::default()
        }
    );

    // A dead job waits 90 days for an admin.
    app.advance(TimeDelta::days(30));
    assert_eq!(
        app.sweep().await,
        Swept {
            dead_jobs: 1,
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
