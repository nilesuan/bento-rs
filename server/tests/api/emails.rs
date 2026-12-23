//! Emails, end to end: a job sends each one that waits in the outbox, and
//! one that fails for good is a dead job, for an admin to see (ADR 0103).

use axum::http::StatusCode;
use jobs_application::Claim;
use kernel::{Actor, PageRequest, TimeDelta};
use notifications_domain::{DeliveryError, Notification, SenderRefusal, jobs::SEND_EMAIL};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{TestApp, TestUser};

async fn dead_jobs(app: &TestApp, admin: &TestUser) -> Vec<Value> {
    let listed = app.get_as(admin, "/api/v1/jobs/dead").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    listed.body["items"].as_array().expect("a page").clone()
}

/// Claims the jobs that wait, as a worker does before it runs them.
async fn claim_jobs(app: &TestApp) -> Vec<Claim> {
    let modules = app.modules();
    modules.queue.settled().await;
    let claims = modules.jobs.claim_jobs.execute(10).await;
    claims.expect("claiming the jobs")
}

/// How many emails to `to` were delivered.
async fn delivered(app: &TestApp, to: &str) -> usize {
    let emails = app.emails().await;
    emails
        .iter()
        .filter(|email| email.to().as_str() == to)
        .count()
}

#[tokio::test]
async fn signing_up_queues_one_job_that_names_the_email_and_sends_it() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;

    // Claimed, and never ended, as by a worker that stops: it runs again
    // once the claim's lease has run out.
    let claims = claim_jobs(&app).await;
    let [claim] = claims.as_slice() else {
        panic!("one job, not {}", claims.len());
    };

    assert_eq!(claim.kind(), SEND_EMAIL);
    let payload: Value = claim.job().payload().expect("JSON");
    let fields = payload.as_object().expect("an object");
    assert_eq!(fields.len(), 1, "nothing but the id: {payload}");
    let id = fields["notification"].as_str().expect("an id");
    assert!(Uuid::parse_str(id).is_ok(), "{id}");

    assert_eq!(delivered(&app, "ada@example.com").await, 0, "still claimed");
    app.advance(TimeDelta::minutes(5));
    assert_eq!(delivered(&app, "ada@example.com").await, 1);
    app.advance(TimeDelta::hours(1));
    assert_eq!(delivered(&app, "ada@example.com").await, 1, "once");
}

/// What shows that an email which fails for good is a dead job (DEBT-01).
#[tokio::test]
async fn an_email_refused_for_good_is_a_dead_job_that_says_nothing_of_it() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    app.emails().await;
    app.refuse_emails(DeliveryError::permanent);
    app.sign_up("ada@example.com").await;

    app.run_jobs().await;

    let dead = dead_jobs(&app, &admin).await;
    let [job] = dead.as_slice() else {
        panic!("one dead job, not {dead:?}");
    };
    assert_eq!(job["kind"], "notifications:SendEmail");
    assert_eq!(job["attempts"], 1, "nothing to try again");
    let email = job["payload"]["notification"].as_str().expect("an id");
    assert_eq!(job["payload"], json!({ "notification": email }));
    assert_eq!(
        job["error"],
        format!(
            "notifications.given_up: email {email} was given up on; its last_error in the outbox \
             says why"
        ),
        "no address, subject, body or reply of the mail server"
    );

    // An admin who retries it, as with any dead job, sends nothing: what
    // the email said is gone, and its recipient may have asked for another.
    app.accept_emails();
    let id = job["id"].as_str().expect("an id");
    let retried = app
        .post_empty_as(&admin, &format!("/api/v1/jobs/dead/{id}/retry"))
        .await;
    assert_eq!(retried.status, StatusCode::ACCEPTED, "{retried:?}");
    assert_eq!(delivered(&app, "ada@example.com").await, 0);
    assert_eq!(
        dead_jobs(&app, &admin).await,
        [json!(null); 0],
        "and is done"
    );
}

#[tokio::test]
async fn an_email_waits_for_a_mail_server_that_is_down_but_not_for_ever() {
    let app = TestApp::in_memory().await;
    let longest_wait = TimeDelta::minutes(16);
    app.refuse_emails(DeliveryError::temporary);
    app.sign_up("early@example.com").await;
    for _ in 1..Notification::MAX_ATTEMPTS {
        app.run_jobs().await;
        app.advance(longest_wait);
    }
    // The last try of the first, and the first of the last.
    app.sign_up("late@example.com").await;
    app.run_jobs().await;

    app.accept_emails();
    app.advance(longest_wait);

    assert_eq!(delivered(&app, "late@example.com").await, 1);
    assert_eq!(delivered(&app, "early@example.com").await, 0);
    let dead = app
        .modules()
        .jobs
        .list_dead_jobs
        .execute(&Actor::system(), None, PageRequest::default())
        .await
        .expect("the dead jobs");
    let [job] = dead.items() else {
        panic!("one dead job, not {dead:?}");
    };
    assert_eq!(job.attempts, Notification::MAX_ATTEMPTS);
}

/// As when the provider's key was revoked, or its password changed
/// (ADR 0102).
#[tokio::test]
async fn emails_wait_while_the_provider_refuses_the_sender_but_no_longer_than_a_day() {
    let app = TestApp::in_memory().await;
    let longest_wait = TimeDelta::minutes(15);
    app.refuse_emails(|reply| {
        let refusal = SenderRefusal {
            provider: "smtp",
            status: 535,
        };
        DeliveryError::sender_refused(refusal, reply)
    });
    app.sign_up("early@example.com").await;
    let mut waited = TimeDelta::zero();
    while waited < Notification::LONGEST_WAIT_FOR_SENDER {
        app.run_jobs().await;
        app.advance(longest_wait);
        waited += longest_wait;
    }
    // The last look at the first, and the first at the last.
    app.sign_up("late@example.com").await;
    app.run_jobs().await;

    app.accept_emails();
    app.advance(longest_wait);

    assert_eq!(delivered(&app, "late@example.com").await, 1);
    assert_eq!(delivered(&app, "early@example.com").await, 0);
    let dead = app
        .modules()
        .jobs
        .list_dead_jobs
        .execute(&Actor::system(), None, PageRequest::default())
        .await
        .expect("the dead jobs");
    let [job] = dead.items() else {
        panic!("one dead job, not {dead:?}");
    };
    assert_eq!(job.attempts, 1, "waiting cost it no try");
}

/// As when the queue did not answer as the email was queued, or an earlier
/// release queued it, which sent emails without jobs.
#[tokio::test]
async fn an_email_left_without_a_job_is_sent_once_it_is_overdue() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;
    for claim in claim_jobs(&app).await {
        let finish = &app.modules().jobs.finish_job;
        finish.execute(&claim, Ok(())).await.expect("lost");
    }
    app.advance(TimeDelta::minutes(9));
    assert_eq!(app.requeue_emails().await, 0, "its job may be on its way");
    assert_eq!(delivered(&app, "ada@example.com").await, 0);

    app.advance(TimeDelta::minutes(1));
    assert_eq!(app.requeue_emails().await, 1);

    assert_eq!(delivered(&app, "ada@example.com").await, 1);
    app.advance(TimeDelta::hours(1));
    assert_eq!(app.requeue_emails().await, 0, "it was sent");
}
