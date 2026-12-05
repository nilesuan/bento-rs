//! Background jobs, end to end: a job that a module queues runs, and a job
//! that dies waits for an admin to retry or delete it.

use axum::http::StatusCode;
use files_domain::jobs::DELETE_CONTENT;
use kernel::NewJob;
use serde_json::{Value, json};

use crate::support::{TestApp, TestUser};

/// Queues a job that can never succeed: its payload names no content.
async fn doomed(app: &TestApp) -> String {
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
