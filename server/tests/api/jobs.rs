//! Background jobs, end to end: a job that a module queues runs, and a job
//! that dies waits for an admin to retry or delete it, over the API or from
//! the command line (`bento dead-jobs`).

use std::time::Duration;

use axum::http::StatusCode;
use files_domain::jobs::DELETE_CONTENT;
use framework::DeadJobs;
use kernel::{AppError, NewJob, TimeDelta};
use serde_json::{Value, json};
use users_domain::jobs::ERASE_USER_DATA;
use uuid::Uuid;

use crate::support::{TestApp, TestUser};

/// Queues a job that can never succeed: its payload names no content.
pub async fn doomed(app: &TestApp) -> String {
    let job = NewJob::new(DELETE_CONTENT, &json!({ "key": "../etc" })).expect("a payload");
    app.enqueue(job).await.to_string()
}

async fn dead_jobs(app: &TestApp, admin: &TestUser) -> Value {
    let listed = app.get_as(admin, "/api/v1/jobs/dead").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    listed.body["items"].clone()
}

#[tokio::test]
async fn deleting_a_file_queues_a_job_that_removes_its_content() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let uploaded = app
        .upload_as(
            &ada,
            "/api/v1/files?name=notes.txt",
            Some("text/plain"),
            b"hi",
        )
        .await;
    let id = uploaded.body["id"].as_str().expect("an id");

    let deleted = app.delete_as(&ada, &format!("/api/v1/files/{id}")).await;

    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(app.run_jobs().await, 1, "the removal of its content");
    assert_eq!(app.run_jobs().await, 0, "done for good");
    assert_eq!(dead_jobs(&app, &admin).await, json!([]));
}

#[tokio::test]
async fn a_job_that_cannot_succeed_waits_for_an_admin_to_retry_or_delete_it() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let id = doomed(&app).await;

    assert_eq!(app.run_jobs().await, 1, "one try: it can never succeed");

    let dead = dead_jobs(&app, &admin).await;
    assert_eq!(dead.as_array().map(Vec::len), Some(1));
    assert_eq!(dead[0]["id"], id);
    assert_eq!(dead[0]["kind"], "files:DeleteContent");
    assert_eq!(dead[0]["payload"], json!({ "key": "../etc" }));
    assert_eq!(dead[0]["attempts"], 1);
    assert_eq!(
        dead[0]["error"],
        r#"job.invalid_payload: "../etc" is not the key of a file's content"#
    );
    let one = app.get_as(&admin, &format!("/api/v1/jobs/dead/{id}")).await;
    assert_eq!(one.body, dead[0]);
    let of_another_kind = app
        .get_as(&admin, "/api/v1/jobs/dead?kind=orders:SendReceipt")
        .await;
    assert_eq!(of_another_kind.body["items"], json!([]));

    let retried = app
        .post_empty_as(&admin, &format!("/api/v1/jobs/dead/{id}/retry"))
        .await;
    assert_eq!(retried.status, StatusCode::ACCEPTED, "{retried:?}");
    assert_eq!(dead_jobs(&app, &admin).await, json!([]), "queued again");
    assert_eq!(app.run_jobs().await, 1, "and run again");
    assert_eq!(dead_jobs(&app, &admin).await[0]["id"], id, "dead again");

    let deleted = app
        .delete_as(&admin, &format!("/api/v1/jobs/dead/{id}"))
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    let gone = app.get_as(&admin, &format!("/api/v1/jobs/dead/{id}")).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    assert_eq!(gone.body["code"], "jobs.not_found");
    assert_eq!(app.run_jobs().await, 0, "deleted, not queued");
}

#[tokio::test]
async fn only_admins_see_dead_jobs_until_a_policy_shares_them() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let id = doomed(&app).await;
    app.run_jobs().await;
    let one = format!("/api/v1/jobs/dead/{id}");
    let retry = format!("{one}/retry");

    assert_eq!(
        app.get("/api/v1/jobs/dead").await.status,
        StatusCode::UNAUTHORIZED
    );
    let listed = app.get_as(&ada, "/api/v1/jobs/dead").await;
    assert_eq!(listed.status, StatusCode::FORBIDDEN);
    assert_eq!(listed.body["code"], "authorization.denied");
    assert_eq!(app.get_as(&ada, &one).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        app.post_empty_as(&ada, &retry).await.status,
        StatusCode::NOT_FOUND,
        "to her, it does not exist"
    );

    let attached = app
        .put_as(&admin, "/api/v1/roles/support/policies/JobsReadOnlyAccess")
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    app.give_role(ada.uuid(), "support").await;

    assert_eq!(dead_jobs(&app, &ada).await[0]["id"], id);
    assert_eq!(app.get_as(&ada, &one).await.status, StatusCode::OK);
    let refused = app.post_empty_as(&ada, &retry).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "she may only look");
    assert_eq!(dead_jobs(&app, &admin).await[0]["id"], id, "still dead");
}

/// The list shows each dead job's payload and error, as reading it does,
/// so it needs `jobs:GetDeadJob` too, for each kind on the page: a policy
/// that keeps a kind's payloads from a reader keeps every page that holds
/// one (ADR 0071).
#[tokio::test]
async fn listing_dead_jobs_needs_the_right_to_read_each_kind_on_the_page() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let id = doomed(&app).await;
    let erasure = NewJob::new(ERASE_USER_DATA, &json!({ "nobody": true })).expect("a payload");
    let erasure = app.enqueue(erasure).await.to_string();
    assert_eq!(app.run_jobs().await, 2, "each dies at its first try");
    app.grant(
        &admin,
        "triage",
        "ListDeadJobsOnly",
        json!({ "Statement": {
            "Effect": "Allow",
            "Action": "jobs:ListDeadJobs",
            "Resource": "urn:bento::jobs:dead-job/*"
        } }),
    )
    .await;
    let triage = app.user_with_role("triage@example.com", "triage").await;
    let listed = "{ deadJobs { nodes { id payload error } } }";

    let names_a_job = |text: &str| text.contains(&id) || text.contains(&erasure);
    let refused = app.get_as(&triage, "/api/v1/jobs/dead").await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{refused:?}");
    assert_eq!(refused.body["code"], "authorization.denied");
    let detail = refused.body["detail"].as_str().expect("a detail");
    assert!(!names_a_job(detail), "it names no job: {detail}");
    let refused = app.graphql_as(&triage, listed, json!({})).await;
    let error = &refused["errors"][0];
    assert_eq!(error["extensions"]["code"], "FORBIDDEN", "{refused}");
    assert_eq!(error["extensions"]["reason"], "authorization.denied");
    let message = error["message"].as_str().expect("a message");
    assert!(!names_a_job(message), "it names no job: {message}");
    let none = app
        .get_as(&triage, "/api/v1/jobs/dead?kind=orders:SendReceipt")
        .await;
    assert_eq!(none.status, StatusCode::OK, "an empty page shows nothing");
    assert_eq!(none.body["items"], json!([]));

    let attached = app
        .put_as(&admin, "/api/v1/roles/triage/policies/JobsReadOnlyAccess")
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    let both = dead_jobs(&app, &triage).await;
    assert_eq!(both.as_array().map(Vec::len), Some(2), "{both}");
    let doomed = both
        .as_array()
        .and_then(|jobs| jobs.iter().find(|job| job["id"] == id))
        .expect("the doomed job");
    assert_eq!(doomed["payload"], json!({ "key": "../etc" }));
    let shown = app.graphql_as(&triage, listed, json!({})).await;
    assert!(shown.get("errors").is_none(), "{shown}");

    app.grant(
        &admin,
        "triage",
        "NoFilesPayloads",
        json!({ "Statement": {
            "Effect": "Deny",
            "Action": "jobs:GetDeadJob",
            "Resource": "urn:bento::jobs:dead-job/*",
            "Condition": { "StringLike": { "jobs:Kind": "files:*" } }
        } }),
    )
    .await;
    for kind in ["", "?kind=files:DeleteContent"] {
        let refused = app
            .get_as(&triage, &format!("/api/v1/jobs/dead{kind}"))
            .await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{kind}: {refused:?}");
        let detail = refused.body["detail"].as_str().expect("a detail");
        assert!(!names_a_job(detail), "it names no job: {detail}");
    }
    let erasures = app
        .get_as(&triage, "/api/v1/jobs/dead?kind=users:EraseUserData")
        .await;
    assert_eq!(erasures.status, StatusCode::OK, "{erasures:?}");
    assert_eq!(erasures.body["items"][0]["id"], erasure);
    assert_eq!(
        erasures.body["items"][0]["payload"],
        json!({ "nobody": true })
    );
}

#[tokio::test]
async fn graphql_lists_retries_and_deletes_dead_jobs() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let id = doomed(&app).await;
    app.run_jobs().await;

    let listed = app
        .graphql_as(
            &admin,
            "{ deadJobs(kind: \"files:DeleteContent\", first: 10) { \
               nodes { id kind payload attempts error } pageInfo { hasNextPage } } }",
            json!({}),
        )
        .await;
    let jobs = &listed["data"]["deadJobs"];
    assert_eq!(jobs["nodes"][0]["id"], id, "{listed}");
    assert_eq!(jobs["nodes"][0]["payload"], json!({ "key": "../etc" }));
    assert_eq!(jobs["pageInfo"]["hasNextPage"], false);

    let retried = app
        .graphql_as(
            &admin,
            "mutation($id: UUID!) { retryDeadJob(id: $id) }",
            json!({ "id": id }),
        )
        .await;
    assert_eq!(retried["data"]["retryDeadJob"], true, "{retried}");
    let read = "query($id: UUID!) { deadJob(id: $id) { id attempts } }";
    let queued = app.graphql_as(&admin, read, json!({ "id": id })).await;
    assert_eq!(queued["data"]["deadJob"], Value::Null, "{queued}");

    app.run_jobs().await;
    let dead_again = app.graphql_as(&admin, read, json!({ "id": id })).await;
    assert_eq!(dead_again["data"]["deadJob"]["attempts"], 1, "{dead_again}");
    let deleted = app
        .graphql_as(
            &admin,
            "mutation($id: UUID!) { deleteDeadJob(id: $id) }",
            json!({ "id": id }),
        )
        .await;
    assert_eq!(deleted["data"]["deleteDeadJob"], true, "{deleted}");
}

/// What `bento dead-jobs <args>` prints, on `app`'s modules.
async fn dead_jobs_command(app: &TestApp, args: &[&str]) -> Result<String, AppError> {
    DeadJobs::from_args(args.iter().map(|arg| (*arg).to_owned()))
        .expect("a call that it knows")
        .run(&app.modules().jobs, Duration::from_secs(30))
        .await
}

/// What the audit log holds on the dead job `id`, newest first: who acted,
/// by kind, and what they did.
async fn recorded(app: &TestApp, admin: &TestUser, id: &str) -> Vec<[String; 2]> {
    let uri = format!("/api/v1/audit/changes?resource=urn:bento::jobs:dead-job/{id}");
    let changes = app.get_as(admin, &uri).await;
    assert_eq!(changes.status, StatusCode::OK, "{changes:?}");
    changes.body["items"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|change| {
            ["actorKind", "action"].map(|field| change[field].as_str().expect(field).to_owned())
        })
        .collect()
}

#[tokio::test]
async fn the_command_line_lists_shows_retries_and_deletes_dead_jobs_as_the_system() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let id = doomed(&app).await;
    app.run_jobs().await;
    let one = format!("/api/v1/jobs/dead/{id}");

    let listed = dead_jobs_command(&app, &["list"]).await.unwrap();
    let over_http = app.get_as(&admin, &one).await.body;
    let died_at = over_http["diedAt"].as_str().expect("a time");
    assert_eq!(
        listed,
        format!("{id}\tfiles:DeleteContent\t1\t{died_at}\tjob.invalid_payload\n"),
        "neither the payload nor what repeats it"
    );
    let shown = dead_jobs_command(&app, &["show", &id]).await.unwrap();
    let shown: Value = serde_json::from_str(&shown).expect("JSON");
    assert_eq!(shown, over_http);
    assert_eq!(shown["payload"], json!({ "key": "../etc" }));
    assert_eq!(
        shown["error"],
        r#"job.invalid_payload: "../etc" is not the key of a file's content"#
    );
    assert!(recorded(&app, &admin, &id).await.is_empty(), "only read");

    let retried = dead_jobs_command(&app, &["retry", &id]).await.unwrap();
    assert!(retried.contains(&id), "{retried}");
    assert_eq!(dead_jobs(&app, &admin).await, json!([]), "queued again");
    assert_eq!(app.run_jobs().await, 1, "and run again");
    assert_eq!(dead_jobs(&app, &admin).await[0]["id"], id, "dead again");

    let deleted = dead_jobs_command(&app, &["delete", &id]).await.unwrap();
    assert!(deleted.contains(&id), "{deleted}");
    let gone = app.get_as(&admin, &one).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    assert_eq!(gone.body["code"], "jobs.not_found");
    assert_eq!(app.run_jobs().await, 0, "deleted, not queued");
    assert_eq!(
        recorded(&app, &admin, &id).await,
        [
            ["SYSTEM", "jobs:DeleteDeadJob"],
            ["SYSTEM", "jobs:RetryDeadJob"]
        ]
    );
}

#[tokio::test]
async fn the_command_line_lists_dead_jobs_a_page_at_a_time_or_of_one_kind() {
    let app = TestApp::in_memory().await;
    let first = doomed(&app).await;
    app.run_jobs().await;
    app.advance(TimeDelta::seconds(1));
    let second = doomed(&app).await;
    app.run_jobs().await;
    let ids = |listed: &str| -> Vec<String> {
        let fields = listed.lines().filter_map(|line| line.split('\t').next());
        fields.map(str::to_owned).collect()
    };

    let newest = dead_jobs_command(&app, &["list", "--limit", "1"]).await;
    let newest = newest.unwrap();
    assert_eq!(ids(&newest), [second.as_str(), "next"]);
    let cursor = newest.trim_end().rsplit('\t').next().expect("a cursor");
    let rest = dead_jobs_command(&app, &["list", "--limit", "1", "--after", cursor]).await;
    assert_eq!(ids(&rest.unwrap()), [first.as_str()], "and no page follows");

    let kind = ["list", "--kind", "files:DeleteContent"];
    let of_the_kind = dead_jobs_command(&app, &kind).await.unwrap();
    assert_eq!(ids(&of_the_kind), [second, first]);
    let kind = ["list", "--kind", "orders:SendReceipt"];
    assert_eq!(dead_jobs_command(&app, &kind).await.unwrap(), "");
    for limit in ["0", "101", "all"] {
        let refused = dead_jobs_command(&app, &["list", "--limit", limit]).await;
        assert_eq!(refused.unwrap_err().code(), "page.invalid_limit");
    }
}

#[tokio::test]
async fn the_command_line_says_when_no_dead_job_has_the_id_and_records_nothing() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let nothing = Uuid::now_v7().to_string();

    for call in ["show", "retry", "delete"] {
        let refused = dead_jobs_command(&app, &[call, &nothing]).await;
        assert_eq!(refused.unwrap_err().code(), "jobs.not_found", "{call}");
    }

    assert!(recorded(&app, &admin, &nothing).await.is_empty());
    assert_eq!(app.run_jobs().await, 0, "nothing was queued");
}
