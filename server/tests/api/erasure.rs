//! Deleting a user, over REST and GraphQL: who may, that their tokens stop
//! at once (ADR 0074), and that every module then erases what it held about
//! them (ADR 0042).

use std::{
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use axum::http::{StatusCode, header};
use files_application::UploadFileInput;
use files_domain::jobs::ERASE_OWNER_FILES;
use framework::{Handlers, Settings, Worker};
use identity_domain::{RevokedTokens, SessionId};
use identity_infrastructure::{InMemoryRevokedTokens, testing::FakeProvider};
use kernel::{
    Actor, AppError, ErasedUser, ErrorKind, NewJob, TimeDelta, Timestamp, UserEraser,
    testing::FakeUserEraser,
};
use notifications_application::QueueEmailInput;
use notifications_domain::DeliveryError;
use serde_json::{Value, json};
use tokio::{sync::Notify, time::timeout};
use users_application::{OwnSteps, RegisterUserInput, UserErasers, UserView};
use users_domain::jobs::ERASE_USER_DATA;
use uuid::Uuid;

use crate::{
    connected_apps::{APPS, caller, connect},
    support::{PASSWORD, TestApp, TestUser},
};

fn user_uri(user: &TestUser) -> String {
    format!("/api/v1/users/{}", user.id)
}

/// What only an admin may read, as RB-02 checks an admin.
const ADMIN_CHECK: &str = "/api/v1/jobs/dead?limit=1";

/// The longest a request or a try of a job may run.
fn longest_run() -> Duration {
    let longest_try = server::program()
        .job_catalog()
        .expect("the modules' jobs")
        .longest_timeout();
    Settings::for_tests().request_timeout.max(longest_try)
}

/// How long after the erasure's first pass the last is due: a minute after
/// the longest a request or a try of a job may run.
fn until_the_last_pass() -> TimeDelta {
    TimeDelta::from_std(longest_run()).expect("a short time") + TimeDelta::minutes(1)
}

/// Runs the erasure's last pass, and what it queues: moves the clock on
/// until it is due. Returns how many tries ran.
async fn run_the_last_pass(app: &TestApp) -> usize {
    app.advance(until_the_last_pass());
    app.run_jobs().await
}

async fn dead_jobs(app: &TestApp, admin: &TestUser) -> Value {
    let listed = app.get_as(admin, "/api/v1/jobs/dead").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    listed.body["items"].clone()
}

#[tokio::test]
async fn only_admins_delete_users_and_others_learn_nothing_new() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    let admin = app.admin("admin@example.com").await;

    let herself = app.delete_as(&ada, &user_uri(&ada)).await;
    assert_eq!(herself.status, StatusCode::FORBIDDEN, "{herself:?}");
    assert_eq!(herself.body["code"], "authorization.denied");
    let by_support = app.delete_as(&support, &user_uri(&ada)).await;
    assert_eq!(
        by_support.status,
        StatusCode::FORBIDDEN,
        "may read, not delete"
    );
    let by_bob = app.delete_as(&bob, &user_uri(&ada)).await;
    assert_eq!(by_bob.status, StatusCode::NOT_FOUND, "{by_bob:?}");
    assert_eq!(by_bob.body["code"], "users.not_found");
    let anonymous = app
        .send(axum::http::Method::DELETE, &user_uri(&ada), None, None)
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        app.get_as(&ada, "/api/v1/users/me").await.status,
        StatusCode::OK,
        "a refused deletion stops no token"
    );

    let deleted = app.delete_as(&admin, &user_uri(&ada)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(deleted.body, Value::Null);
    let again = app.delete_as(&admin, &user_uri(&ada)).await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    assert_eq!(again.body["code"], "users.not_found");
    assert_eq!(
        app.get_as(&admin, &user_uri(&ada)).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_graphql_mutation_deletes_users_for_admins_only() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let mutation = "mutation($id: UUID!) { deleteUser(id: $id) }";

    let refused = app
        .graphql_as(&ada, mutation, json!({ "id": ada.id }))
        .await;
    let error = &refused["errors"][0]["extensions"];
    assert_eq!(error["code"], "FORBIDDEN", "{refused}");
    assert_eq!(error["reason"], "authorization.denied");

    let deleted = app
        .graphql_as(&admin, mutation, json!({ "id": ada.id }))
        .await;
    assert!(deleted.get("errors").is_none(), "{deleted}");
    assert_eq!(deleted["data"]["deleteUser"], true);
    assert_eq!(app.run_jobs().await, 1, "the erasure's first pass");
    assert_eq!(
        app.sign_in("ada@example.com", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// A deleted admin's token is refused as the deletion answers, before any
/// job runs: they can do nothing more with it, such as give someone a role
/// (ADR 0074). Other tokens, the deleting admin's included, keep working.
#[tokio::test]
async fn a_deleted_admins_token_is_refused_before_any_job_runs() {
    let app = TestApp::in_memory().await;
    let root = app.admin("root@example.com").await;
    let eve = app.admin("eve@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    assert_eq!(app.get_as(&eve, ADMIN_CHECK).await.status, StatusCode::OK);

    let deleted = app.delete_as(&root, &user_uri(&eve)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");

    let refused = app.get_as(&eve, ADMIN_CHECK).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{refused:?}");
    assert_eq!(
        refused.headers[header::WWW_AUTHENTICATE],
        r#"Bearer error="invalid_token""#
    );
    let promoted = app
        .put_as(&eve, &format!("/api/v1/users/{}/roles/admin", bob.id))
        .await;
    assert_eq!(promoted.status, StatusCode::UNAUTHORIZED, "{promoted:?}");
    assert_eq!(
        app.get_as(&bob, ADMIN_CHECK).await.status,
        StatusCode::FORBIDDEN,
        "bob was not made an admin"
    );
    assert_eq!(app.get_as(&root, ADMIN_CHECK).await.status, StatusCode::OK);
    assert_eq!(
        app.get_as(&bob, "/api/v1/users/me").await.status,
        StatusCode::OK
    );
    assert_eq!(app.run_jobs().await, 1, "the erasure's first pass, after");
}

/// A list of revoked tokens that notes for how long each principal is to
/// stay on it.
#[derive(Default)]
struct NotesHowLong {
    list: InMemoryRevokedTokens,
    principals: Mutex<Vec<(Uuid, TimeDelta)>>,
}

#[async_trait]
impl RevokedTokens for NotesHowLong {
    async fn begin(&self) -> Result<(), AppError> {
        self.list.begin().await
    }

    async fn revoke_sessions(
        &self,
        sessions: &[SessionId],
        ttl: TimeDelta,
    ) -> Result<(), AppError> {
        self.list.revoke_sessions(sessions, ttl).await
    }

    async fn revoke_principal(&self, principal: Uuid, ttl: TimeDelta) -> Result<(), AppError> {
        self.principals
            .lock()
            .expect("not poisoned")
            .push((principal, ttl));
        self.list.revoke_principal(principal, ttl).await
    }

    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        self.list.is_revoked(principal, session, issued_at).await
    }

    async fn delete_expired(&self, limit: u32) -> Result<u64, AppError> {
        self.list.delete_expired(limit).await
    }
}

/// How long the entry of whoever is deleted lasts depends on how long a
/// request may run, which the modules get from the server's settings
/// (ADR 0144).
#[tokio::test]
async fn whoever_is_deleted_stays_listed_for_as_long_as_this_servers_requests_need() {
    let list = Arc::new(NotesHowLong::default());
    // Not the default: the entries follow the setting.
    let request_timeout = Duration::from_secs(120);
    let app = TestApp::with_revoked_tokens_and_request_timeout(list.clone(), request_timeout).await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let etl = app
        .post_as(
            &admin,
            "/api/v1/service-accounts",
            json!({ "name": "etl", "description": "" }),
        )
        .await;
    assert_eq!(etl.status, StatusCode::CREATED, "{etl:?}");
    let etl: Uuid = etl.body["id"]
        .as_str()
        .and_then(|id| id.parse().ok())
        .expect("an id");

    let deleted = [
        app.delete_as(&admin, &user_uri(&ada)).await,
        app.delete_as(&admin, &format!("/api/v1/service-accounts/{etl}"))
            .await,
    ];

    for answer in deleted {
        assert_eq!(answer.status, StatusCode::NO_CONTENT, "{answer:?}");
    }
    let an_hour_and_a_minute = TimeDelta::minutes(61);
    let kept = an_hour_and_a_minute + TimeDelta::minutes(2 * 2);
    let noted = || list.principals.lock().expect("not poisoned").split_off(0);
    assert_eq!(noted(), [(ada.uuid(), kept), (etl, kept)], "the requests'");
    assert_eq!(app.run_jobs().await, 1, "the erasure's first pass");
    let twice = [(ada.uuid(), kept); 2];
    assert_eq!(noted(), twice, "its own step's, then identity's");
}

#[tokio::test]
async fn the_graphql_mutation_stops_the_deleted_users_tokens_at_once() {
    let app = TestApp::in_memory().await;
    let root = app.admin("root@example.com").await;
    let eve = app.admin("eve@example.com").await;
    let mutation = "mutation($id: UUID!) { deleteUser(id: $id) }";

    let deleted = app
        .graphql_as(&root, mutation, json!({ "id": eve.id }))
        .await;
    assert!(deleted.get("errors").is_none(), "{deleted}");

    let refused = app.get_as(&eve, ADMIN_CHECK).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{refused:?}");
    assert_eq!(
        refused.headers[header::WWW_AUTHENTICATE],
        r#"Bearer error="invalid_token""#
    );
    assert_eq!(app.get_as(&root, ADMIN_CHECK).await.status, StatusCode::OK);
    assert_eq!(app.run_jobs().await, 1, "the erasure's first pass, after");
}

/// Users may not delete themselves unless a project attaches a policy that
/// lets them (ADR 0042). Then the token that deleted the account is refused
/// from its next request, before any job runs.
#[tokio::test]
async fn users_who_delete_themselves_are_signed_out_at_once() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    app.grant(
        &admin,
        "authenticated",
        "DeleteYourself",
        json!({ "Statement": [{
            "Sid": "DeleteYourself",
            "Effect": "Allow",
            "Action": "users:DeleteUser",
            "Resource": "urn:bento::users:user/${principal:Id}"
        }] }),
    )
    .await;

    let deleted = app.delete_as(&ada, &user_uri(&ada)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");

    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
    assert_eq!(
        me.headers[header::WWW_AUTHENTICATE],
        r#"Bearer error="invalid_token""#
    );
    assert_eq!(
        app.get_as(&bob, "/api/v1/users/me").await.status,
        StatusCode::OK
    );
    assert_eq!(app.run_jobs().await, 1, "the erasure's first pass, after");
}

#[tokio::test]
async fn an_account_made_again_with_the_address_keeps_what_is_its_own() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let old = app.sign_up("ada@example.com").await;
    let deleted = app.delete_as(&admin, &user_uri(&old)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");

    // Before the erasure has run, and before its last pass.
    let new = app.sign_up("ada@example.com").await;
    assert_ne!(new.id, old.id);
    assert_eq!(app.run_jobs().await, 1, "the old account's first pass");
    assert_eq!(run_the_last_pass(&app).await, 1, "and its last");

    let token = app.emailed_token("ada@example.com", "verify-email").await;
    let verified = app
        .post("/api/v1/auth/verify-email", json!({ "token": token }))
        .await;
    assert_eq!(verified.status, StatusCode::NO_CONTENT, "{verified:?}");
    assert_eq!(
        app.get_as(&new, "/api/v1/users/me").await.body["id"],
        new.id.as_str()
    );
    assert_eq!(
        app.get_as(&old, "/api/v1/users/me").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_deleted_user_leaves_nothing_behind_in_any_module() {
    let app = TestApp::with_apps().await;
    let admin = app.admin("admin@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    // Identity: a session, an app that she let in, an email link to verify
    // the address, and one to reset the password still in the outbox, since
    // the mail server is down.
    let ada = app.sign_up("ada@example.com").await;
    let her_app = connect(&app, &ada).await;
    assert_eq!(caller(&app, &her_app.access).await, Some(ada.uuid()));
    let verify = app.emailed_token("ada@example.com", "verify-email").await;
    app.refuse_emails(DeliveryError::temporary);
    let reset = app
        .post(
            "/api/v1/auth/request-password-reset",
            json!({ "email": "ada@example.com" }),
        )
        .await;
    assert_eq!(reset.status, StatusCode::ACCEPTED, "{reset:?}");
    assert_eq!(
        app.run_jobs().await,
        1,
        "the job that writes the reset's email"
    );
    // Access: a role, a group and a policy of her own.
    app.give_role(ada.uuid(), "support").await;
    app.put_json_as(&admin, "/api/v1/groups/ops", json!({}))
        .await;
    for member in [&ada, &bob] {
        let added = app
            .put_as(&admin, &format!("/api/v1/groups/ops/members/{}", member.id))
            .await;
        assert_eq!(added.status, StatusCode::NO_CONTENT, "{added:?}");
    }
    let policy = app
        .put_json_as(
            &admin,
            "/api/v1/policies/AdasOwn",
            json!({ "document": { "Statement": { "Effect": "Allow", "Action": "users:ListUsers", "Resource": "*" } } }),
        )
        .await;
    assert_eq!(policy.status, StatusCode::OK, "{policy:?}");
    let attached = app
        .put_as(
            &admin,
            &format!("/api/v1/users/{}/policies/AdasOwn", ada.id),
        )
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    // Features: a rollout that names her.
    let rollout = app
        .put_json_as(
            &admin,
            "/api/v1/features/orders:Reorder",
            json!({ "users": [ada.id, bob.id] }),
        )
        .await;
    assert_eq!(rollout.status, StatusCode::OK, "{rollout:?}");
    // Orders and files.
    let order = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(order.status, StatusCode::CREATED, "{order:?}");
    let file = app
        .upload_as(
            &ada,
            "/api/v1/files?name=notes.txt",
            Some("text/plain"),
            b"hello",
        )
        .await;
    assert_eq!(file.status, StatusCode::CREATED, "{file:?}");
    // Her session works, on the access token she has now.
    let ada = app.refresh(&ada).await;
    assert_eq!(
        app.get_as(&ada, "/api/v1/users/me").await.status,
        StatusCode::OK
    );

    let deleted = app.delete_as(&admin, &user_uri(&ada)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(
        app.run_jobs().await,
        2,
        "the erasure's first pass, then the removal of her file's content"
    );
    assert_eq!(
        run_the_last_pass(&app).await,
        1,
        "with nothing left to erase"
    );

    assert_eq!(dead_jobs(&app, &admin).await, json!([]), "nothing failed");
    // Users.
    assert_eq!(
        app.get_as(&admin, &user_uri(&ada)).await.status,
        StatusCode::NOT_FOUND
    );
    let listed = app.get_as(&admin, "/api/v1/users").await;
    assert!(
        listed.body["items"]
            .as_array()
            .expect("a page")
            .iter()
            .all(|user| user["id"] != ada.id.as_str()),
        "{listed:?}"
    );
    // Identity: no token, no app, no password and no link of hers works.
    let token = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(token.status, StatusCode::UNAUTHORIZED, "{token:?}");
    assert_eq!(caller(&app, &her_app.access).await, None);
    let hers = format!("{APPS}?userId={}", ada.id);
    let apps = app.get_as(&admin, &hers).await;
    assert_eq!(apps.status, StatusCode::OK, "{apps:?}");
    assert_eq!(apps.body["items"], json!([]));
    let refreshed = app
        .post(
            "/api/v1/auth/refresh",
            json!({ "refreshToken": ada.refresh_token }),
        )
        .await;
    assert_eq!(refreshed.status, StatusCode::UNAUTHORIZED, "{refreshed:?}");
    assert_eq!(
        app.sign_in("ada@example.com", PASSWORD).await.status,
        StatusCode::UNAUTHORIZED
    );
    let verified = app
        .post("/api/v1/auth/verify-email", json!({ "token": verify }))
        .await;
    assert_eq!(
        verified.body["code"], "identity.invalid_link",
        "{verified:?}"
    );
    // Notifications: the reset email is never sent, even once the mail
    // server is back, and its job runs again.
    app.accept_emails();
    app.advance(TimeDelta::minutes(1));
    let emails = app.emails().await;
    assert!(
        emails
            .iter()
            .all(|email| !email.body().contains("/reset-password")),
        "the reset link was not sent"
    );
    // Access: out of the group, and her policy is attached to no one.
    let members = app.get_as(&admin, "/api/v1/groups/ops/members").await;
    assert_eq!(members.status, StatusCode::OK, "{members:?}");
    let member_ids: Vec<&Value> = members.body["items"]
        .as_array()
        .expect("a page")
        .iter()
        .map(|member| &member["id"])
        .collect();
    assert_eq!(member_ids, [&json!(bob.id)], "{members:?}");
    // Access recorded what it took away from her, as the system, for good
    // (ADR 0041).
    let records = app
        .get_as(
            &admin,
            &format!("/api/v1/access/changes?principal={}&limit=1", ada.id),
        )
        .await;
    assert_eq!(records.status, StatusCode::OK, "{records:?}");
    let latest = &records.body["items"][0];
    assert_eq!(
        [
            &latest["actorKind"],
            &latest["actorId"],
            &latest["action"],
            &latest["resource"],
        ],
        [
            &json!("SYSTEM"),
            &Value::Null,
            &json!("users:DeleteUser"),
            &json!(format!("urn:bento::users:user/{}", ada.id)),
        ],
        "{records:?}"
    );
    let dropped = app.delete_as(&admin, "/api/v1/policies/AdasOwn").await;
    assert_eq!(dropped.status, StatusCode::NO_CONTENT, "{dropped:?}");
    // Features.
    let features = app.get_as(&admin, "/api/v1/features").await;
    let reorder = features
        .body
        .as_array()
        .expect("a list")
        .iter()
        .find(|feature| feature["name"] == "orders:Reorder")
        .expect("declared");
    assert_eq!(reorder["rollout"]["users"], json!([bob.id]));
    // Orders and files.
    let order_id = order.body["id"].as_str().expect("an id");
    assert_eq!(
        app.get_as(&admin, &format!("/api/v1/orders/{order_id}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let file_id = file.body["id"].as_str().expect("an id");
    assert_eq!(
        app.get_as(&admin, &format!("/api/v1/files/{file_id}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(app.file_contents(), 0, "its content is gone too");
    // Bob kept his.
    assert_eq!(
        app.get_as(&bob, "/api/v1/users/me").await.status,
        StatusCode::OK
    );
}

/// Behind a provider, this server cannot stop the provider's tokens: one
/// that is still good after its user was deleted here makes them a new,
/// empty account, with the same id. So a user is deleted at the provider
/// first, and here once their last token has expired.
#[tokio::test]
async fn behind_a_provider_a_live_token_brings_a_deleted_user_back_empty() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = TestUser::with_token("ada@example.com", provider.token("ada"));
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    let id = me.body["id"].as_str().expect("an id").to_owned();
    let admin = TestUser::with_token("root@example.com", provider.token("root"));
    let root = app.get_as(&admin, "/api/v1/users/me").await;
    app.give_role(
        root.body["id"]
            .as_str()
            .expect("an id")
            .parse()
            .expect("a UUID"),
        "admin",
    )
    .await;
    let upload = app
        .upload_as(
            &ada,
            "/api/v1/files?name=notes.txt",
            Some("text/plain"),
            b"hello",
        )
        .await;
    assert_eq!(upload.status, StatusCode::CREATED, "{upload:?}");

    let deleted = app.delete_as(&admin, &format!("/api/v1/users/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(app.run_jobs().await, 2);
    assert_eq!(run_the_last_pass(&app).await, 1);
    // Refused for as long as a try of a pass may still be running.
    app.advance(until_the_last_pass());

    let back = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(back.status, StatusCode::OK, "{back:?}");
    assert_eq!(back.body["id"], id.as_str(), "the same id");
    let files = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(files.body["items"], json!([]), "but nothing of before");
}

/// An admin, behind `provider`: its user `root`, given the role.
async fn provider_admin(app: &TestApp, provider: &FakeProvider) -> TestUser {
    let admin = TestUser::with_token("root@example.com", provider.token("root"));
    let root = app.get_as(&admin, "/api/v1/users/me").await;
    assert_eq!(root.status, StatusCode::OK, "{root:?}");
    let id = root.body["id"].as_str().expect("an id").parse();
    app.give_role(id.expect("a UUID"), "admin").await;
    admin
}

/// Behind a provider, a deleted user's identity cannot make its account
/// again, under the same id, until the erasure has finished: its token is
/// refused with `users.erasure_pending`, over REST and GraphQL, and no
/// account is made. Once the latest last pass has ended the erasure, it
/// enrols again, and a last pass that a later one superseded, run after
/// that, changes nothing of the new account (#279). Here the first pass's
/// first try fails at identity's step once the account is gone, and queues
/// a last pass; its next try succeeds, and queues the latest, due later. A
/// worker takes the earlier one and stops: it comes back once its lease has
/// run out.
#[tokio::test]
async fn behind_a_provider_an_identity_enrols_again_only_once_its_erasure_has_finished() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = TestUser::with_token("ada@example.com", provider.token("ada"));
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    let id = me.body["id"].as_str().expect("an id").to_owned();
    let admin = provider_admin(&app, &provider).await;
    // Their emails, if any, which the worker below has no handler for.
    app.emails().await;
    let identity = Arc::new(RefusingTheScript::default());
    let worker = worker_with_identity_step(&app, identity.clone());
    let deleted = app.delete_as(&admin, &format!("/api/v1/users/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(
        worker.run_due().await.len(),
        1,
        "the first pass's first try, which fails at identity's step"
    );
    identity.allow_it();
    app.advance(TimeDelta::seconds(15));
    assert_eq!(app.run_jobs().await, 1, "its next try, which succeeds");

    let refused = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{refused:?}");
    assert_eq!(refused.body["code"], "users.erasure_pending");
    let over_graphql = app
        .send(
            axum::http::Method::POST,
            "/graphql",
            Some(json!({ "query": "{ me { id } }" }).to_string()),
            Some(&format!("Bearer {}", ada.access_token)),
        )
        .await;
    assert_eq!(
        over_graphql.status,
        StatusCode::CONFLICT,
        "{over_graphql:?}"
    );
    assert_eq!(over_graphql.body["code"], "users.erasure_pending");
    let account = app.get_as(&admin, &format!("/api/v1/users/{id}")).await;
    assert_eq!(account.status, StatusCode::NOT_FOUND, "no account was made");

    // The last pass that the first try queued is due first: a worker takes
    // it, and stops before it has run it.
    app.advance(until_the_last_pass() - TimeDelta::seconds(15));
    let claims = app
        .modules()
        .jobs
        .claim_jobs
        .execute(16)
        .await
        .expect("a claim");
    let [claim] = claims.as_slice() else {
        panic!("the last pass that the first try queued, alone");
    };
    let held: Value = claim.job().payload().expect("a payload");
    assert!(held.get("lastPassAt").is_some(), "a last pass: {held}");
    app.advance(TimeDelta::seconds(15));
    assert_eq!(app.run_jobs().await, 1, "the latest last pass");

    // The erasure has ended, but another copy of that pass, or a first
    // pass, that read the record before then may still be erasing by the
    // id, for as long as a try may run: the id stays refused that long,
    // and a minute.
    let ended = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(ended.status, StatusCode::CONFLICT, "{ended:?}");
    assert_eq!(ended.body["code"], "users.erasure_pending");
    app.advance(until_the_last_pass() - TimeDelta::seconds(1));
    let almost = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(almost.status, StatusCode::CONFLICT, "{almost:?}");
    app.advance(TimeDelta::seconds(1));

    let back = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(back.status, StatusCode::OK, "{back:?}");
    assert_eq!(back.body["id"], id.as_str(), "the same id");
    app.give_role(id.parse().expect("a UUID"), "admin").await;
    let upload = app
        .upload_as(
            &ada,
            "/api/v1/files?name=notes.txt",
            Some("text/plain"),
            b"hello",
        )
        .await;
    assert_eq!(upload.status, StatusCode::CREATED, "{upload:?}");

    // The lease of the worker that stopped has run out.
    app.advance(TimeDelta::minutes(5));
    assert_eq!(
        app.run_jobs().await,
        1,
        "the last pass that the latest superseded, back"
    );

    let still = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(still.status, StatusCode::OK, "{still:?}");
    assert_eq!(still.body["id"], id.as_str());
    let files = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(
        files.body["items"].as_array().map(Vec::len),
        Some(1),
        "{files:?}"
    );
    assert_eq!(
        app.get_as(&ada, ADMIN_CHECK).await.status,
        StatusCode::OK,
        "and the role it was given"
    );
}

/// The record that keeps a deleted user's id refused once their erasure
/// has ended is deleted by the retention sweep once the id is no longer
/// refused, and not before: the erasure keeps nothing for good (ADR 0094).
#[tokio::test]
async fn the_sweep_deletes_the_record_of_an_erasure_once_its_id_is_no_longer_refused() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let deleted = app.delete_as(&admin, &user_uri(&ada)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(app.run_jobs().await, 1, "the first pass");
    assert_eq!(app.sweep().await.erasures, 0, "while it goes on");
    assert_eq!(run_the_last_pass(&app).await, 1, "the latest last pass");
    app.advance(until_the_last_pass() - TimeDelta::seconds(1));
    assert_eq!(app.sweep().await.erasures, 0, "while its id is refused");

    app.advance(TimeDelta::seconds(1));

    assert_eq!(app.sweep().await.erasures, 1);
    assert_eq!(app.sweep().await.erasures, 0, "once");
}

/// Behind a provider, a first pass of the erasure that runs again once the
/// erasure has finished, as a queue that delivers at least once may deliver
/// it, changes nothing of the account that the same identity made since,
/// under the same id: not the account, not its link to the provider, not
/// the role it was given, not its files (#279).
#[tokio::test]
async fn behind_a_provider_a_first_pass_run_again_after_the_erasure_has_finished_changes_nothing() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = TestUser::with_token("ada@example.com", provider.token("ada"));
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    let id = me.body["id"].as_str().expect("an id").to_owned();
    let admin = provider_admin(&app, &provider).await;
    let deleted = app.delete_as(&admin, &format!("/api/v1/users/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    // A worker takes the first pass and stops before it has run it: the
    // pass runs once its lease has run out, and queues the last.
    let claims = app
        .modules()
        .jobs
        .claim_jobs
        .execute(16)
        .await
        .expect("a claim");
    let [claim] = claims.as_slice() else {
        panic!("the first pass alone");
    };
    let first: Value = claim.job().payload().expect("a payload");
    app.advance(until_the_last_pass() + TimeDelta::minutes(5));
    assert_eq!(app.run_jobs().await, 1, "the first pass");
    assert_eq!(run_the_last_pass(&app).await, 1, "its last pass");
    // Refused for as long as a try of a pass may still be running.
    app.advance(until_the_last_pass());

    let back = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(back.status, StatusCode::OK, "{back:?}");
    assert_eq!(back.body["id"], id.as_str(), "the same id");
    app.give_role(id.parse().expect("a UUID"), "admin").await;
    let upload = app
        .upload_as(
            &ada,
            "/api/v1/files?name=notes.txt",
            Some("text/plain"),
            b"hello",
        )
        .await;
    assert_eq!(upload.status, StatusCode::CREATED, "{upload:?}");

    // The queue delivers the first pass again.
    app.enqueue(NewJob::new(ERASE_USER_DATA, &first).expect("a payload"))
        .await;
    let ran = app.run_jobs().await;

    let still = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(still.status, StatusCode::OK, "{still:?}");
    assert_eq!(still.body["id"], id.as_str());
    let files = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(
        files.body["items"].as_array().map(Vec::len),
        Some(1),
        "{files:?}"
    );
    assert_eq!(
        app.get_as(&ada, ADMIN_CHECK).await.status,
        StatusCode::OK,
        "and the role it was given"
    );
    assert_eq!(ran, 1, "the first pass, again, and nothing it queued");
    assert_eq!(run_the_last_pass(&app).await, 0, "no last pass after it");
}

/// Behind a provider, the files module's job for the rest of a deleted
/// owner's files, run late, deletes none of the files of the account that
/// the same identity made since, under the same id: only those created
/// until the pass that queued it. Here a copy of it comes back once the
/// erasure has finished, as a queue that hands a job out twice, or an
/// admin's retry of a copy that died, would bring it (#279).
#[tokio::test]
async fn behind_a_provider_a_late_job_for_the_rest_of_the_files_keeps_those_of_the_account_made_again()
 {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = TestUser::with_token("ada@example.com", provider.token("ada"));
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    let id = me.body["id"].as_str().expect("an id").to_owned();
    let admin = provider_admin(&app, &provider).await;
    // More than the erasure deletes at a time: it leaves the rest to a job.
    for n in 0..101 {
        let upload = app
            .upload_as(
                &ada,
                &format!("/api/v1/files?name=old-{n}.txt"),
                Some("text/plain"),
                b"old",
            )
            .await;
        assert_eq!(upload.status, StatusCode::CREATED, "{upload:?}");
    }
    let deleted = app.delete_as(&admin, &format!("/api/v1/users/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    let worker = Worker::new(
        &app.modules().jobs,
        app.modules().job_handlers.clone(),
        NonZeroU32::new(16).expect("not zero"),
    );
    assert_eq!(worker.run_due().await.len(), 1, "the erasure's first pass");
    // What the first pass queued: the job for the rest of her files, and
    // the removal of each content it deleted.
    let claims = app
        .modules()
        .jobs
        .claim_jobs
        .execute(500)
        .await
        .expect("a claim");
    let rest: Vec<_> = claims
        .iter()
        .filter(|claim| claim.kind().name() != "files:DeleteContent")
        .map(|claim| {
            let payload: Value = claim.job().payload().expect("a payload");
            (claim.kind(), payload)
        })
        .collect();
    let [(kind, payload)] = rest.as_slice() else {
        panic!("one job for the rest of her files: {rest:?}");
    };
    // Its lease runs out, and it runs with the last pass, which ends the
    // erasure.
    run_the_last_pass(&app).await;
    app.advance(until_the_last_pass());
    let back = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(back.status, StatusCode::OK, "{back:?}");
    assert_eq!(back.body["id"], id.as_str(), "the same id");
    let files = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(files.body["items"], json!([]), "nothing of before");
    let upload = app
        .upload_as(
            &ada,
            "/api/v1/files?name=new.txt",
            Some("text/plain"),
            b"new",
        )
        .await;
    assert_eq!(upload.status, StatusCode::CREATED, "{upload:?}");

    app.enqueue(NewJob::new(*kind, payload).expect("a payload"))
        .await;
    app.run_jobs().await;

    let files = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(files.status, StatusCode::OK, "{files:?}");
    assert_eq!(
        files.body["items"].as_array().map(Vec::len),
        Some(1),
        "the file of the account made again stays: {files:?}"
    );
    let content = app
        .download_as(
            &ada,
            &format!(
                "/api/v1/files/{}/content",
                upload.body["id"].as_str().expect("an id")
            ),
        )
        .await;
    assert_eq!(content.status, StatusCode::OK);
    assert_eq!(content.body, b"new");
}

/// Behind a provider, a job that a release before 0.3.0 queued for the rest
/// of a deleted owner's files, whose payload is the owner's id alone,
/// deletes none of the files of the account that the same identity made
/// since, under the same id (ADR 0142). Here it runs once the erasure has
/// finished, as a job whose tries had failed, or a copy that a queue hands
/// out again, may.
#[tokio::test]
async fn behind_a_provider_a_late_files_job_of_a_release_before_0_3_keeps_those_of_the_account_made_again()
 {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = TestUser::with_token("ada@example.com", provider.token("ada"));
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    let id = me.body["id"].as_str().expect("an id").to_owned();
    let admin = provider_admin(&app, &provider).await;
    let deleted = app.delete_as(&admin, &format!("/api/v1/users/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(app.run_jobs().await, 1, "the erasure's first pass");
    let late = TimeDelta::minutes(20);
    app.enqueue(
        NewJob::new(ERASE_OWNER_FILES, &id)
            .expect("a payload")
            .at(app.now() + late),
    )
    .await;
    assert_eq!(run_the_last_pass(&app).await, 1, "its last pass alone");
    app.advance(until_the_last_pass());
    let back = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(back.status, StatusCode::OK, "{back:?}");
    assert_eq!(back.body["id"], id.as_str(), "the same id");
    let upload = app
        .upload_as(
            &ada,
            "/api/v1/files?name=new.txt",
            Some("text/plain"),
            b"new",
        )
        .await;
    assert_eq!(upload.status, StatusCode::CREATED, "{upload:?}");

    app.advance(late);
    let ran = app.run_jobs().await;

    let files = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(files.status, StatusCode::OK, "{files:?}");
    assert_eq!(
        files.body["items"].as_array().map(Vec::len),
        Some(1),
        "the file of the account made again stays: {files:?}"
    );
    assert_eq!(ran, 1, "the late job, and none that it queued");
}

/// A request that was running when a user was deleted may still write for
/// them after the erasure's first pass: an order past its check of the
/// customer, an upload storing its content, an email on its way to the
/// outbox, a rollout an admin was changing. The last pass, due once such
/// requests have ended, erases what they wrote.
#[tokio::test]
async fn what_lands_after_the_first_pass_the_last_one_erases() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    // The orders module now remembers that she is a customer.
    let first = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(first.status, StatusCode::CREATED, "{first:?}");
    let deleted = app.delete_as(&admin, &user_uri(&ada)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(app.run_jobs().await, 1, "the first pass");
    assert_eq!(
        app.get_as(&ada, "/api/v1/users/me").await.status,
        StatusCode::UNAUTHORIZED,
        "her token is refused from now on"
    );

    // Requests her token let in before, still running. The mail server is
    // down, so that the emails they queue are still in the outbox when the
    // last pass comes.
    app.refuse_emails(DeliveryError::temporary);
    let as_her = Actor::user(ada.uuid());
    let modules = app.modules();
    let order = app.seed_order(&ada, 100).await;
    let files = modules.files.as_ref().expect("the module is on");
    let file = files
        .upload_file
        .execute(
            &as_her,
            UploadFileInput {
                name: "late.txt".to_owned(),
                content_type: None,
                content: b"late".to_vec().into(),
            },
        )
        .await
        .expect("storing its content");
    // Emails about her account, and to her address alone.
    for account_id in [Some(ada.uuid()), None] {
        modules
            .notifications
            .queue_email
            .execute(QueueEmailInput {
                account_id,
                to: ada.email.clone(),
                subject: "Your request".to_owned(),
                body: "Queued after the first pass.".to_owned(),
            })
            .await
            .expect("queued");
    }
    let rollout = app
        .put_json_as(
            &admin,
            "/api/v1/features/orders:Reorder",
            json!({ "users": [ada.id, bob.id] }),
        )
        .await;
    assert_eq!(rollout.status, StatusCode::OK, "{rollout:?}");

    app.advance(until_the_last_pass() - TimeDelta::seconds(5));
    assert_eq!(
        app.run_jobs().await,
        0,
        "the last pass waits until such requests have ended"
    );
    app.advance(TimeDelta::seconds(5));
    assert_eq!(
        app.run_jobs().await,
        2,
        "the last pass, then the removal of the file's content"
    );

    assert_eq!(dead_jobs(&app, &admin).await, json!([]), "nothing failed");
    for uri in [
        format!("/api/v1/orders/{order}"),
        format!("/api/v1/files/{}", file.id),
    ] {
        let found = app.get_as(&admin, &uri).await;
        assert_eq!(found.status, StatusCode::NOT_FOUND, "{uri}: {found:?}");
    }
    assert_eq!(app.file_contents(), 0);
    app.accept_emails();
    app.advance(TimeDelta::minutes(1));
    assert!(
        app.emails()
            .await
            .iter()
            .all(|email| email.subject().as_str() != "Your request"),
        "neither email is sent once the mail server is back, and its job runs again"
    );
    let features = app.get_as(&admin, "/api/v1/features").await;
    let reorder = features
        .body
        .as_array()
        .expect("a list")
        .iter()
        .find(|feature| feature["name"] == "orders:Reorder")
        .expect("declared");
    assert_eq!(reorder["rollout"]["users"], json!([bob.id]));
}

/// Identity's step of the erasure, and the end of the user's sessions,
/// while the identity module's cache server refuses the list's script, as
/// one whose ACL changed under running instances does: it fails until the
/// server allows the script again. It stands in for identity's eraser,
/// which still deletes the rest meanwhile, as its own tests show, so that
/// the job runs as the worker runs it.
#[derive(Default)]
struct RefusingTheScript(AtomicBool);

impl RefusingTheScript {
    fn allow_it(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl UserEraser for RefusingTheScript {
    async fn erase_user(&self, _: &ErasedUser) -> Result<(), AppError> {
        if self.0.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(AppError::internal(
                "NOPERM this user has no permissions to run the 'eval' command",
            ))
        }
    }
}

/// The account's deletion, after which the erasure waits until the test
/// lets it go on.
struct WaitsOnceTheAccountIsGone {
    account: Arc<dyn UserEraser>,
    gone: Notify,
    go_on: Notify,
}

#[async_trait]
impl UserEraser for WaitsOnceTheAccountIsGone {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.account.erase_user(user).await?;
        self.gone.notify_one();
        self.go_on.notified().await;
        Ok(())
    }
}

/// A worker of the erasure's jobs and the files module's, as the server's
/// runs them, but for the users module's own steps, which `own` takes, and
/// identity's, which `identity` takes.
fn worker_with(app: &TestApp, own: OwnSteps, identity: Arc<dyn UserEraser>) -> Worker {
    let modules = app.modules();
    let files = modules.files.as_ref().expect("the module is on");
    let erasers: UserErasers = vec![
        ("identity", identity),
        ("orders", app.orders_eraser()),
        ("files", files.user_eraser()),
        ("notifications", modules.notifications.user_eraser()),
    ];
    let mut handlers = Handlers::default();
    handlers.add(files.job_handlers()).expect("files' handlers");
    handlers
        .add(modules.users.job_handlers(own, erasers))
        .expect("the erasure's handler");
    Worker::new(
        &modules.jobs,
        handlers,
        NonZeroU32::new(16).expect("not zero"),
    )
}

/// A worker of the erasure's jobs and the files module's, as the server's
/// runs them, but for what the identity module's list of revoked tokens
/// does: `identity` ends the user's sessions, and takes identity's step.
fn worker_with_identity_step(app: &TestApp, identity: Arc<RefusingTheScript>) -> Worker {
    let own = OwnSteps {
        sessions: identity.clone(),
        ..app.modules().users.own_steps()
    };
    worker_with(app, own, identity)
}

/// A first pass of the erasure of `user`, which `DeleteUser` queues before
/// it ends the user's sessions and deletes their account. It carries what a
/// release before #279 gave it, and no id of the erasure: the users module
/// has no record of one here for it to name (ADR 0094).
fn first_pass(app: &TestApp, user: &TestUser) -> NewJob {
    let payload = json!({
        "userId": user.uuid(),
        "email": user.email,
        "deletedAt": app.now(),
    });
    NewJob::new(ERASE_USER_DATA, &payload).expect("a payload")
}

/// A worker may take the erasure's job before the request that queued it
/// has ended the user's sessions. Their token is refused all the same once
/// the account has gone, before identity's step has run: until then it
/// would keep every right that their roles give (ADR 0144).
#[tokio::test]
async fn no_token_works_once_the_job_has_deleted_the_account() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let eve = app.admin("eve@example.com").await;
    // The sign-ups' emails, which this test's worker has no handler for.
    app.emails().await;
    let own = app.modules().users.own_steps();
    let account = Arc::new(WaitsOnceTheAccountIsGone {
        account: own.account,
        gone: Notify::new(),
        go_on: Notify::new(),
    });
    let own = OwnSteps {
        account: account.clone(),
        sessions: own.sessions,
    };
    let worker = worker_with(&app, own, Arc::new(FakeUserEraser::new()));
    app.enqueue(first_pass(&app, &eve)).await;
    assert_eq!(app.get_as(&eve, ADMIN_CHECK).await.status, StatusCode::OK);

    let (ran, (found, by_eve)) = tokio::join!(worker.run_due(), async {
        timeout(Duration::from_secs(30), account.gone.notified())
            .await
            .expect("the job deletes her account");
        let found = app.get_as(&admin, &user_uri(&eve)).await;
        let by_eve = app.get_as(&eve, ADMIN_CHECK).await;
        account.go_on.notify_one();
        (found, by_eve)
    });

    assert_eq!(ran.len(), 1, "the erasure's first pass");
    assert_eq!(found.status, StatusCode::NOT_FOUND, "she is gone");
    assert_eq!(by_eve.status, StatusCode::UNAUTHORIZED, "{by_eve:?}");
}

/// While identity's step keeps failing, the worker still deletes the
/// account and erases the other modules, and the first try sets one last
/// pass, however often the job is tried. Past their 20 tries, the job and
/// that last pass wait as dead jobs, and an admin who retries them once the
/// server allows the script again ends the erasure (RB-07).
#[tokio::test]
async fn while_identitys_step_keeps_failing_one_last_pass_waits_with_the_job_for_an_admin() {
    let app = TestApp::in_memory().await;
    app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let order = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(order.status, StatusCode::CREATED, "{order:?}");
    // Both sign-ups' emails, which this test's worker has no handler for.
    app.emails().await;
    let identity = Arc::new(RefusingTheScript::default());
    let worker = worker_with_identity_step(&app, identity.clone());
    // As `DeleteUser` queued it before the list refused to stop her
    // tokens: the request failed with 500, and left her account.
    app.enqueue(first_pass(&app, &ada)).await;

    let mut tries = worker.run_due().await.len();
    for _ in 0..60 {
        app.advance(TimeDelta::hours(1));
        tries += worker.run_due().await.len();
    }

    assert_eq!(
        tries, 40,
        "20 tries of the first pass, and 20 of the one last pass that its first try set"
    );
    let signed_in = app.sign_in("admin@example.com", PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    let admin = TestUser::with_token(
        "admin@example.com",
        signed_in.body["accessToken"]
            .as_str()
            .expect("a token")
            .to_owned(),
    );
    for uri in [
        user_uri(&ada),
        format!(
            "/api/v1/orders/{}",
            order.body["id"].as_str().expect("an id")
        ),
    ] {
        let found = app.get_as(&admin, &uri).await;
        assert_eq!(found.status, StatusCode::NOT_FOUND, "{uri}: {found:?}");
    }
    let dead = dead_jobs(&app, &admin).await;
    let dead = dead.as_array().expect("a list");
    assert_eq!(dead.len(), 2, "the first pass and its last: {dead:?}");
    for job in dead {
        assert_eq!(job["kind"], "users:EraseUserData");
        assert_eq!(job["attempts"], 20);
    }
    assert_eq!(
        dead.iter()
            .filter(|job| job["payload"].get("lastPassAt").is_some())
            .count(),
        1,
        "one last pass: {dead:?}"
    );

    identity.allow_it();
    for job in dead {
        let retried = app
            .post_empty_as(
                &admin,
                &format!(
                    "/api/v1/jobs/dead/{}/retry",
                    job["id"].as_str().expect("an id")
                ),
            )
            .await;
        assert_eq!(retried.status, StatusCode::ACCEPTED, "{retried:?}");
    }
    assert_eq!(worker.run_due().await.len(), 2, "both succeed");
    app.advance(until_the_last_pass());
    assert_eq!(
        worker.run_due().await.len(),
        1,
        "the last pass that the first queued as it succeeded"
    );
    assert_eq!(dead_jobs(&app, &admin).await, json!([]), "nothing failed");
    app.advance(TimeDelta::hours(1));
    assert_eq!(worker.run_due().await, [], "the erasure has ended");
}

/// `user`, signed in again, once their access token has expired.
async fn signed_in_again(app: &TestApp, user: &TestUser) -> TestUser {
    let signed_in = app.sign_in(&user.email, PASSWORD).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{signed_in:?}");
    TestUser::with_token(
        &user.email,
        signed_in.body["accessToken"]
            .as_str()
            .expect("a token")
            .to_owned(),
    )
}

/// Registers an account under `id`, as the provider flow does for an
/// identity that enrols again.
async fn enrol_again(app: &TestApp, id: uuid::Uuid) -> Result<UserView, AppError> {
    app.modules()
        .users
        .register_user
        .execute(RegisterUserInput {
            id: Some(id),
            email: "ada@example.com".to_owned(),
            name: "Ada".to_owned(),
        })
        .await
}

/// While the erasure's first pass or its latest last pass waits as a dead
/// job, no account is made under the user's id. Once the erasure has
/// finished, an admin's retry of a dead pass that a later one superseded
/// changes nothing of the account made since, its grants or its data
/// (#279).
#[tokio::test]
async fn a_dead_pass_keeps_the_id_refused_and_its_retry_changes_nothing_once_the_user_is_back() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    // Both sign-ups' emails, which this test's worker has no handler for.
    app.emails().await;
    let modules = app.modules();
    let identity = Arc::new(RefusingTheScript::default());
    let worker = worker_with_identity_step(&app, identity.clone());
    let deleted = app.delete_as(&admin, &user_uri(&ada)).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    let mut tries = worker.run_due().await.len();
    for _ in 0..60 {
        app.advance(TimeDelta::hours(1));
        tries += worker.run_due().await.len();
    }
    assert_eq!(tries, 40, "the first pass and its last die");

    let refused = enrol_again(&app, ada.uuid()).await.unwrap_err();
    assert_eq!(refused.code(), "users.erasure_pending", "{refused:?}");
    assert_eq!(refused.kind(), ErrorKind::Conflict);
    let admin = signed_in_again(&app, &admin).await;
    let dead = dead_jobs(&app, &admin).await;
    let dead = dead.as_array().expect("a list").clone();
    let (last, first): (Vec<_>, Vec<_>) = dead
        .iter()
        .partition(|job| job["payload"].get("lastPassAt").is_some());
    let ([earlier], [first]) = (last.as_slice(), first.as_slice()) else {
        panic!("the first pass and one last pass: {dead:?}");
    };
    let retry = |job: &Value| {
        format!(
            "/api/v1/jobs/dead/{}/retry",
            job["id"].as_str().expect("an id")
        )
    };

    identity.allow_it();
    let retried = app.post_empty_as(&admin, &retry(first)).await;
    assert_eq!(retried.status, StatusCode::ACCEPTED, "{retried:?}");
    assert_eq!(worker.run_due().await.len(), 1, "the first pass succeeds");
    let refused = enrol_again(&app, ada.uuid()).await.unwrap_err();
    assert_eq!(
        refused.code(),
        "users.erasure_pending",
        "until the last pass that it queued has run"
    );
    app.advance(until_the_last_pass());
    assert_eq!(worker.run_due().await.len(), 1, "the latest last pass");
    let refused = enrol_again(&app, ada.uuid()).await.unwrap_err();
    assert_eq!(
        refused.code(),
        "users.erasure_pending",
        "for as long as a try of a pass may still be running"
    );
    app.advance(until_the_last_pass());

    let back = enrol_again(&app, ada.uuid())
        .await
        .expect("the erasure has finished");
    assert_eq!(back.id, ada.uuid());
    app.give_role(ada.uuid(), "admin").await;
    let order = app.seed_order(&ada, 100).await;

    let retried = app.post_empty_as(&admin, &retry(earlier)).await;
    assert_eq!(retried.status, StatusCode::ACCEPTED, "{retried:?}");
    assert_eq!(
        worker.run_due().await.len(),
        1,
        "the dead last pass, retried"
    );

    for uri in [user_uri(&ada), format!("/api/v1/orders/{order}")] {
        let found = app.get_as(&admin, &uri).await;
        assert_eq!(found.status, StatusCode::OK, "{uri}: {found:?}");
    }
    let still_admin = modules
        .access
        .authorizer
        .authorize(
            &Actor::user(ada.uuid()),
            &users_domain::authorization::DELETE_USER
                .on(users_domain::authorization::user(uuid::Uuid::now_v7())),
        )
        .await;
    assert!(still_admin.is_ok(), "her role stays: {still_admin:?}");
    assert_eq!(dead_jobs(&app, &admin).await, json!([]), "nothing failed");
}
