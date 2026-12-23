//! Deleting a user, over REST and GraphQL: who may, that their tokens stop
//! at once (ADR 0074), and that every module then erases what it held about
//! them (ADR 0042).

use std::{
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::http::{StatusCode, header};
use files_application::UploadFileInput;
use identity_infrastructure::testing::FakeProvider;
use kernel::{Actor, AppError, ErasedUser, NewJob, TimeDelta, UserEraser};
use notifications_application::QueueEmailInput;
use notifications_domain::DeliveryError;
use orders_application::PlaceOrderInput;
use serde_json::{Value, json};
use server::{Handlers, Settings, Worker};
use users_application::UserErasers;
use users_domain::jobs::ERASE_USER_DATA;

use crate::support::{PASSWORD, TestApp, TestUser};

fn user_uri(user: &TestUser) -> String {
    format!("/api/v1/users/{}", user.id)
}

/// What only an admin may read, as RB-02 checks an admin.
const ADMIN_CHECK: &str = "/api/v1/jobs/dead?limit=1";

/// The longest a request or a try of a job may run.
fn longest_run() -> std::time::Duration {
    let longest_try = server::job_catalog()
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
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    // Identity: a session, an email link to verify the address, and one to
    // reset the password still in the outbox, since the mail server is down.
    let ada = app.sign_up("ada@example.com").await;
    let verify = app.emailed_token("ada@example.com", "verify-email").await;
    app.refuse_emails(DeliveryError::temporary);
    let reset = app
        .post(
            "/api/v1/auth/request-password-reset",
            json!({ "email": "ada@example.com" }),
        )
        .await;
    assert_eq!(reset.status, StatusCode::ACCEPTED, "{reset:?}");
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
    // Identity: no token, no password and no link of hers works.
    let token = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(token.status, StatusCode::UNAUTHORIZED, "{token:?}");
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
            .all(|email| !email.body().contains("/reset-password?token=")),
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

    let back = app.get_as(&ada, "/api/v1/users/me").await;
    assert_eq!(back.status, StatusCode::OK, "{back:?}");
    assert_eq!(back.body["id"], id.as_str(), "the same id");
    let files = app.get_as(&ada, "/api/v1/files").await;
    assert_eq!(files.body["items"], json!([]), "but nothing of before");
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
    let order = modules
        .orders
        .place_order
        .execute(&as_her, PlaceOrderInput { total_cents: 100 })
        .await
        .expect("past its check of the customer");
    let file = modules
        .files
        .upload_file
        .execute(
            &as_her,
            UploadFileInput {
                name: "late.txt".to_owned(),
                content_type: None,
                content: b"late".to_vec(),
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
        format!("/api/v1/orders/{}", order.id),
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

/// Identity's step of the erasure while the identity module's cache server
/// refuses the list's script, as one whose ACL changed under running
/// instances does: it fails until the server allows the script again. It
/// stands in for identity's eraser, which still deletes the rest
/// meanwhile, as its own tests show, so that the job runs as the worker
/// runs it.
#[derive(Default)]
struct RefusingTheScript(AtomicBool);

impl RefusingTheScript {
    fn allow_it(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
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
    let modules = app.modules();
    let identity = Arc::new(RefusingTheScript::default());
    let erasers: UserErasers = vec![
        ("identity", identity.clone()),
        ("orders", modules.orders.user_eraser()),
        ("files", modules.files.user_eraser()),
        ("notifications", modules.notifications.user_eraser()),
    ];
    let mut handlers = Handlers::default();
    handlers
        .add(modules.files.job_handlers())
        .expect("files' handlers");
    handlers
        .add(
            modules
                .users
                .job_handlers(modules.users.account_eraser(), erasers, longest_run()),
        )
        .expect("the erasure's handler");
    let worker = Worker::new(
        &modules.jobs,
        handlers,
        NonZeroU32::new(16).expect("not zero"),
    );
    // As `DeleteUser` queued it before the list refused to stop her
    // tokens: the request failed with 500, and left her account.
    app.enqueue(
        NewJob::new(
            ERASE_USER_DATA,
            &json!({
                "userId": ada.uuid(),
                "email": ada.email,
                "deletedAt": app.now(),
            }),
        )
        .expect("a payload"),
    )
    .await;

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
