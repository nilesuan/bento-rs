//! The records of who changed what, and when, end to end: the access
//! module's and the identity module's (ADR 0041), the features, users and
//! jobs modules' (ADR 0049), the orders and files modules' (ADR 0054), and
//! the audit module's one list of them all (ADR 0047), over REST and
//! GraphQL, for admins only.

use axum::http::StatusCode;
use files_domain::jobs::DELETE_CONTENT;
use kernel::{NewJob, TimeDelta, Timestamp};
use serde_json::{Value, json};

use crate::support::{TestApp, TestUser};

/// Each record of a page, as `(actorKind, actorId, action, resource,
/// related)`.
fn records(items: &Value) -> Vec<(String, Value, String, String, Value)> {
    items
        .as_array()
        .expect("items")
        .iter()
        .map(|change| {
            (
                change["actorKind"].as_str().expect("a kind").to_owned(),
                change["actorId"].clone(),
                change["action"].as_str().expect("an action").to_owned(),
                change["resource"].as_str().expect("a resource").to_owned(),
                change["related"].clone(),
            )
        })
        .collect()
}

fn record(
    kind: &str,
    by: &TestUser,
    action: &str,
    resource: &str,
    related: Option<&str>,
) -> (String, Value, String, String, Value) {
    (
        kind.to_owned(),
        json!(by.id),
        action.to_owned(),
        resource.to_owned(),
        json!(related),
    )
}

#[tokio::test]
async fn admins_read_who_changed_access_and_when_over_rest() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let ada_urn = format!("urn:bento::users:user/{}", ada.id);
    for (response, what) in [
        (
            app.put_as(&admin, &format!("/api/v1/users/{}/roles/support", ada.id))
                .await,
            "give a role",
        ),
        (
            app.put_as(&admin, &format!("/api/v1/users/{}/roles/support", ada.id))
                .await,
            "give it again, which changes nothing",
        ),
        (
            app.put_as(
                &admin,
                &format!("/api/v1/users/{}/policies/AccessReadOnlyAccess", ada.id),
            )
            .await,
            "attach a policy",
        ),
        (
            app.delete_as(&admin, &format!("/api/v1/users/{}/roles/support", ada.id))
                .await,
            "take the role away",
        ),
    ] {
        assert_eq!(
            response.status,
            StatusCode::NO_CONTENT,
            "{what}: {response:?}"
        );
    }

    let by_admin = app
        .get_as(
            &admin,
            &format!("/api/v1/access/changes?actor={}", admin.id),
        )
        .await;
    assert_eq!(by_admin.status, StatusCode::OK, "{by_admin:?}");
    assert_eq!(
        records(&by_admin.body["items"]),
        [
            record(
                "USER",
                &admin,
                "access:RevokeRole",
                "urn:bento::access:role/support",
                None
            ),
            record(
                "USER",
                &admin,
                "access:AttachUserPolicy",
                &ada_urn,
                Some("urn:bento::access:policy/AccessReadOnlyAccess")
            ),
            record(
                "USER",
                &admin,
                "access:AssignRole",
                "urn:bento::access:role/support",
                None
            ),
        ]
    );
    let latest = &by_admin.body["items"][0];
    assert_eq!(latest["principalId"], json!(ada.id));
    assert!(latest["changedAt"].is_string());
    assert!(latest["id"].is_string());

    // `bento grant-role`, as `app.admin` gives the role, acts as the system.
    let given_to_admin = app
        .get_as(
            &admin,
            &format!("/api/v1/access/changes?principal={}", admin.id),
        )
        .await;
    assert_eq!(
        records(&given_to_admin.body["items"]),
        [(
            "SYSTEM".to_owned(),
            Value::Null,
            "access:AssignRole".to_owned(),
            "urn:bento::access:role/admin".to_owned(),
            Value::Null
        )]
    );
    let about_ada = app
        .get_as(
            &admin,
            &format!("/api/v1/access/changes?resource={ada_urn}&limit=1"),
        )
        .await;
    assert_eq!(records(&about_ada.body["items"]).len(), 1);
    assert_eq!(about_ada.body["nextCursor"], Value::Null);

    // A page at a time, the newest first, the built-ins installed at
    // startup last.
    let first = app.get_as(&admin, "/api/v1/access/changes?limit=2").await;
    let next = first.body["nextCursor"].as_str().expect("more");
    let second = app
        .get_as(
            &admin,
            &format!("/api/v1/access/changes?limit=2&after={next}"),
        )
        .await;
    assert_eq!(
        records(&first.body["items"])[0].2,
        "access:RevokeRole",
        "the newest first"
    );
    assert_ne!(first.body["items"][1]["id"], second.body["items"][0]["id"]);

    for (caller, status) in [
        (Some(&ada), StatusCode::FORBIDDEN),
        (None, StatusCode::UNAUTHORIZED),
    ] {
        let refused = match caller {
            Some(user) => app.get_as(user, "/api/v1/access/changes").await,
            None => app.get("/api/v1/access/changes").await,
        };
        assert_eq!(refused.status, status, "{refused:?}");
    }
    let bad = app
        .get_as(&admin, "/api/v1/access/changes?actor=not-a-uuid")
        .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
    assert_eq!(bad.body["code"], "request.invalid_query");
}

#[tokio::test]
async fn admins_read_who_managed_service_accounts_over_rest() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let created = app
        .post_as(
            &admin,
            "/api/v1/service-accounts",
            json!({ "name": "etl", "description": "" }),
        )
        .await;
    let id = created.body["id"].as_str().expect("an id").to_owned();
    let secret = app
        .post_as(
            &admin,
            &format!("/api/v1/service-accounts/{id}/secrets"),
            json!({}),
        )
        .await;
    let secret_id = secret.body["id"].as_str().expect("an id").to_owned();
    let revoked = app
        .delete_as(
            &admin,
            &format!("/api/v1/service-accounts/{id}/secrets/{secret_id}"),
        )
        .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{revoked:?}");
    let given = app
        .put_as(
            &admin,
            &format!("/api/v1/service-accounts/{id}/roles/support"),
        )
        .await;
    assert_eq!(given.status, StatusCode::NO_CONTENT, "{given:?}");
    let deleted = app
        .delete_as(&admin, &format!("/api/v1/service-accounts/{id}"))
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");

    let changes = app.get_as(&admin, "/api/v1/identity/changes").await;
    assert_eq!(changes.status, StatusCode::OK, "{changes:?}");
    let account = format!("urn:bento::identity:service-account/{id}");
    let client_secret = format!("urn:bento::identity:client-secret/{secret_id}");
    assert_eq!(
        records(&changes.body["items"]),
        [
            record(
                "USER",
                &admin,
                "identity:DeleteServiceAccount",
                &account,
                None
            ),
            record(
                "USER",
                &admin,
                "identity:RevokeClientSecret",
                &account,
                Some(&client_secret)
            ),
            record(
                "USER",
                &admin,
                "identity:CreateClientSecret",
                &account,
                Some(&client_secret)
            ),
            record(
                "USER",
                &admin,
                "identity:CreateServiceAccount",
                &account,
                None
            ),
        ]
    );
    assert!(
        changes.body["items"]
            .as_array()
            .expect("items")
            .iter()
            .all(|change| change["principalId"] == json!(id)),
        "{changes:?}"
    );
    let about_the_secret = app
        .get_as(
            &admin,
            &format!("/api/v1/identity/changes?resource={client_secret}"),
        )
        .await;
    assert_eq!(records(&about_the_secret.body["items"]).len(), 2);
    let its_grants = app
        .get_as(&admin, &format!("/api/v1/access/changes?principal={id}"))
        .await;
    assert_eq!(
        records(&its_grants.body["items"]),
        [
            record(
                "USER",
                &admin,
                "identity:DeleteServiceAccount",
                &account,
                None
            ),
            record(
                "USER",
                &admin,
                "access:AssignRole",
                "urn:bento::access:role/support",
                None
            ),
        ],
        "access records taking away what it was given"
    );
    let refused = app.get_as(&ada, "/api/v1/identity/changes").await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{refused:?}");
}

#[tokio::test]
async fn admins_read_changes_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    app.graphql_as(
        &admin,
        "mutation($id: UUID!) { assignRole(userId: $id, role: \"support\") }",
        json!({ "id": ada.id }),
    )
    .await;
    app.graphql_as(
        &admin,
        "mutation { createServiceAccount(input: { name: \"etl\", description: \"\" }) { id } }",
        json!({}),
    )
    .await;
    let query = "query($actor: UUID) {
        accessChanges(actor: $actor, first: 1) {
            edges { node { actorKind actorId action resource principalId } }
            pageInfo { hasNextPage }
        }
        identityChanges(actor: $actor) {
            edges { node { actorKind action resource principalId } }
        }
    }";

    let response = app
        .graphql_as(&admin, query, json!({ "actor": admin.id }))
        .await;

    assert_eq!(response["errors"], Value::Null, "{response}");
    assert_eq!(
        response["data"]["accessChanges"]["edges"][0]["node"],
        json!({
            "actorKind": "USER",
            "actorId": admin.id,
            "action": "access:AssignRole",
            "resource": "urn:bento::access:role/support",
            "principalId": ada.id,
        })
    );
    assert_eq!(
        response["data"]["accessChanges"]["pageInfo"]["hasNextPage"], false,
        "the admin made one change here"
    );
    let created = &response["data"]["identityChanges"]["edges"][0]["node"];
    assert_eq!(created["action"], "identity:CreateServiceAccount");
    assert_eq!(
        created["resource"],
        format!(
            "urn:bento::identity:service-account/{}",
            created["principalId"].as_str().expect("an id")
        )
    );

    let refused = app.graphql_as(&ada, query, json!({})).await;
    let errors = refused["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 2, "{refused}");
    for error in errors {
        assert_eq!(error["extensions"]["code"], "FORBIDDEN", "{refused}");
        assert_eq!(error["extensions"]["reason"], "authorization.denied");
    }
}

/// The action of each record of a page.
fn actions(items: &Value) -> Vec<String> {
    records(items)
        .into_iter()
        .map(|(_, _, action, _, _)| action)
        .collect()
}

#[tokio::test]
async fn admins_read_every_modules_changes_in_one_list_over_rest() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let given = app
        .put_as(&admin, &format!("/api/v1/users/{}/roles/support", ada.id))
        .await;
    assert_eq!(given.status, StatusCode::NO_CONTENT, "{given:?}");
    let created = app
        .post_as(
            &admin,
            "/api/v1/service-accounts",
            json!({ "name": "etl", "description": "" }),
        )
        .await;
    let id = created.body["id"].as_str().expect("an id").to_owned();
    let secret = app
        .post_as(
            &admin,
            &format!("/api/v1/service-accounts/{id}/secrets"),
            json!({}),
        )
        .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{secret:?}");
    let rollout = app
        .put_json_as(
            &admin,
            "/api/v1/features/orders:Reorder",
            json!({ "everyone": true }),
        )
        .await;
    assert_eq!(rollout.status, StatusCode::OK, "{rollout:?}");
    let taken = app
        .delete_as(&admin, &format!("/api/v1/users/{}/roles/support", ada.id))
        .await;
    assert_eq!(taken.status, StatusCode::NO_CONTENT, "{taken:?}");

    let mine = format!("/api/v1/audit/changes?actor={}", admin.id);
    let all = app.get_as(&admin, &mine).await;
    assert_eq!(all.status, StatusCode::OK, "{all:?}");
    let newest_first = [
        "access:RevokeRole",
        "features:UpdateFeature",
        "identity:CreateClientSecret",
        "identity:CreateServiceAccount",
        "access:AssignRole",
    ];
    assert_eq!(actions(&all.body["items"]), newest_first);

    // A page at a time, across both modules, with one cursor.
    let mut walked = Vec::new();
    let mut page = app.get_as(&admin, &format!("{mine}&limit=1")).await;
    loop {
        walked.extend(actions(&page.body["items"]));
        let Some(next) = page.body["nextCursor"].as_str().map(ToOwned::to_owned) else {
            break;
        };
        page = app
            .get_as(&admin, &format!("{mine}&limit=1&after={next}"))
            .await;
    }
    assert_eq!(walked, newest_first);

    let account = format!("urn:bento::identity:service-account/{id}");
    let about_it = app
        .get_as(&admin, &format!("/api/v1/audit/changes?resource={account}"))
        .await;
    assert_eq!(
        actions(&about_it.body["items"]),
        [
            "identity:CreateClientSecret",
            "identity:CreateServiceAccount"
        ]
    );

    let about_the_feature = app
        .get_as(
            &admin,
            "/api/v1/audit/changes?resource=urn:bento::features:feature/orders:Reorder",
        )
        .await;
    assert_eq!(
        records(&about_the_feature.body["items"]),
        [record(
            "USER",
            &admin,
            "features:UpdateFeature",
            "urn:bento::features:feature/orders:Reorder",
            None
        )]
    );
    assert_eq!(
        about_the_feature.body["items"][0]["principalId"],
        Value::Null
    );

    for (caller, status) in [
        (Some(&ada), StatusCode::FORBIDDEN),
        (None, StatusCode::UNAUTHORIZED),
    ] {
        let refused = match caller {
            Some(user) => app.get_as(user, "/api/v1/audit/changes").await,
            None => app.get("/api/v1/audit/changes").await,
        };
        assert_eq!(refused.status, status, "{refused:?}");
    }
    let bad = app
        .get_as(&admin, "/api/v1/audit/changes?after=not-a-cursor")
        .await;
    assert_eq!(bad.status, StatusCode::UNPROCESSABLE_ENTITY, "{bad:?}");
    assert_eq!(bad.body["code"], "page.invalid_cursor");
}

#[tokio::test]
async fn admins_read_every_modules_changes_in_one_list_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    app.graphql_as(
        &admin,
        "mutation($id: UUID!) { assignRole(userId: $id, role: \"support\") }",
        json!({ "id": ada.id }),
    )
    .await;
    app.graphql_as(
        &admin,
        "mutation { createServiceAccount(input: { name: \"etl\", description: \"\" }) { id } }",
        json!({}),
    )
    .await;
    let query = "query($actor: UUID, $after: String) {
        auditChanges(actor: $actor, first: 1, after: $after) {
            edges { node { actorKind actorId action } }
            pageInfo { hasNextPage endCursor }
        }
    }";

    let first = app
        .graphql_as(&admin, query, json!({ "actor": admin.id }))
        .await;
    assert_eq!(first["errors"], Value::Null, "{first}");
    let page = &first["data"]["auditChanges"];
    assert_eq!(
        page["edges"][0]["node"],
        json!({
            "actorKind": "USER",
            "actorId": admin.id,
            "action": "identity:CreateServiceAccount",
        })
    );
    assert_eq!(page["pageInfo"]["hasNextPage"], true, "{first}");
    let second = app
        .graphql_as(
            &admin,
            query,
            json!({ "actor": admin.id, "after": page["pageInfo"]["endCursor"] }),
        )
        .await;
    let page = &second["data"]["auditChanges"];
    assert_eq!(
        page["edges"][0]["node"]["action"], "access:AssignRole",
        "{second}"
    );
    assert_eq!(page["pageInfo"]["hasNextPage"], false, "{second}");

    let refused = app.graphql_as(&ada, query, json!({})).await;
    let error = &refused["errors"][0];
    assert_eq!(error["extensions"]["code"], "FORBIDDEN", "{refused}");
    assert_eq!(error["extensions"]["reason"], "authorization.denied");
}

#[tokio::test]
async fn a_deny_of_a_modules_own_list_holds_in_the_one_list() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    // Everything, but who changed access: `*` allows `audit:ListChanges`.
    let policy = app
        .put_json_as(
            &admin,
            "/api/v1/policies/EverythingButAccessHistory",
            json!({ "document": { "Statement": [
                { "Effect": "Allow", "Action": "*", "Resource": "*" },
                { "Effect": "Deny", "Action": "access:ListChanges", "Resource": "*" }
            ] } }),
        )
        .await;
    assert_eq!(policy.status, StatusCode::OK, "{policy:?}");
    let attached = app
        .put_as(
            &admin,
            &format!(
                "/api/v1/users/{}/policies/EverythingButAccessHistory",
                ada.id
            ),
        )
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");

    let own = app.get_as(&ada, "/api/v1/access/changes").await;
    assert_eq!(own.status, StatusCode::FORBIDDEN, "{own:?}");
    let one = app.get_as(&ada, "/api/v1/audit/changes").await;
    assert_eq!(one.status, StatusCode::FORBIDDEN, "{one:?}");
    assert_eq!(one.body["code"], "authorization.denied");
    let refused = app
        .graphql_as(
            &ada,
            "{ auditChanges(first: 10) { edges { node { action } } } }",
            json!({}),
        )
        .await;
    assert_eq!(
        refused["errors"][0]["extensions"]["reason"], "authorization.denied",
        "{refused}"
    );

    // The rest of what `*` allows still holds.
    let identity = app.get_as(&ada, "/api/v1/identity/changes").await;
    assert_eq!(identity.status, StatusCode::OK, "{identity:?}");
}

#[tokio::test]
async fn the_one_list_says_who_deleted_a_user_and_what_the_erasure_took() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let given = app
        .put_as(&admin, &format!("/api/v1/users/{}/roles/support", ada.id))
        .await;
    assert_eq!(given.status, StatusCode::NO_CONTENT, "{given:?}");
    let file = upload(&app, &ada, "notes.txt").await;
    let order = place_order(&app, &ada).await;

    let deleted = app
        .delete_as(&admin, &format!("/api/v1/users/{}", ada.id))
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    app.run_jobs().await;
    let erased = app.get_as(&admin, &format!("/api/v1/files/{file}")).await;
    assert_eq!(
        erased.status,
        StatusCode::NOT_FOUND,
        "the erasure deleted her file, and recorded nothing of it (ADR 0049): {erased:?}"
    );
    let erased = app.get_as(&admin, &format!("/api/v1/orders/{order}")).await;
    assert_eq!(
        erased.status,
        StatusCode::NOT_FOUND,
        "the erasure deleted her order, and recorded nothing of it (ADR 0049): {erased:?}"
    );

    let about_ada = app
        .get_as(
            &admin,
            &format!("/api/v1/audit/changes?principal={}", ada.id),
        )
        .await;
    assert_eq!(about_ada.status, StatusCode::OK, "{about_ada:?}");
    let ada_urn = format!("urn:bento::users:user/{}", ada.id);
    assert_eq!(
        records(&about_ada.body["items"]),
        [
            // Access's part of the erasure: the job took her role away.
            (
                "SYSTEM".to_owned(),
                Value::Null,
                "users:DeleteUser".to_owned(),
                ada_urn.clone(),
                Value::Null
            ),
            // The deletion, by the admin who asked for it. The job found
            // the account gone, so the users module recorded it once.
            record("USER", &admin, "users:DeleteUser", &ada_urn, None),
            record(
                "USER",
                &admin,
                "access:AssignRole",
                "urn:bento::access:role/support",
                None
            ),
        ]
    );
}

/// Uploads a small text file as `user`, and returns its id.
async fn upload(app: &TestApp, user: &TestUser, name: &str) -> String {
    let uploaded = app
        .upload_as(
            user,
            &format!("/api/v1/files?name={name}"),
            Some("text/plain"),
            b"hello",
        )
        .await;
    assert_eq!(uploaded.status, StatusCode::CREATED, "{uploaded:?}");
    uploaded.body["id"].as_str().expect("an id").to_owned()
}

/// When a record says its change was made, as REST (`Z`) or GraphQL
/// (`+00:00`) writes it.
fn changed_at(change: &Value) -> Timestamp {
    change["changedAt"]
        .as_str()
        .expect("a time")
        .parse()
        .expect("an RFC 3339 time")
}

#[tokio::test]
async fn the_one_list_says_who_deleted_another_users_file_over_rest() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let hers = upload(&app, &ada, "diary.txt").await;
    let own = upload(&app, &ada, "notes.txt").await;
    // So that the app's clock is not the system's.
    app.advance(TimeDelta::minutes(5));

    let before = app.now();
    let deleted = app
        .delete_as(&admin, &format!("/api/v1/files/{hers}"))
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    let after = app.now();
    let again = app
        .delete_as(&admin, &format!("/api/v1/files/{hers}"))
        .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND, "{again:?}");
    let her_own = app.delete_as(&ada, &format!("/api/v1/files/{own}")).await;
    assert_eq!(her_own.status, StatusCode::NO_CONTENT, "{her_own:?}");

    let about_ada = app
        .get_as(
            &admin,
            &format!("/api/v1/audit/changes?principal={}", ada.id),
        )
        .await;
    assert_eq!(about_ada.status, StatusCode::OK, "{about_ada:?}");
    let file = format!("urn:bento::files:file/{hers}");
    assert_eq!(
        records(&about_ada.body["items"]),
        [record("USER", &admin, "files:DeleteFile", &file, None)],
        "the admin's deletion of her file, once: neither the request that found it gone \
         nor hers of her own file adds one"
    );
    let deletion = &about_ada.body["items"][0];
    assert_eq!(deletion["principalId"], json!(ada.id), "whose file it was");
    let at = changed_at(deletion);
    assert!(
        before <= at && at <= after,
        "{at:?} is on the app's clock, as the file went: {before:?} to {after:?}"
    );
    let by_resource = app
        .get_as(&admin, &format!("/api/v1/audit/changes?resource={file}"))
        .await;
    assert_eq!(by_resource.body["items"], about_ada.body["items"]);
}

#[tokio::test]
async fn the_one_list_says_who_deleted_another_users_file_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let hers = upload(&app, &ada, "diary.txt").await;
    let own = upload(&app, &ada, "notes.txt").await;
    app.advance(TimeDelta::minutes(5));
    let delete = "mutation($id: UUID!) { deleteFile(id: $id) }";

    let before = app.now();
    let deleted = app.graphql_as(&admin, delete, json!({ "id": hers })).await;
    assert_eq!(deleted["data"]["deleteFile"], true, "{deleted}");
    let after = app.now();
    let again = app.graphql_as(&admin, delete, json!({ "id": hers })).await;
    assert_eq!(
        again["errors"][0]["extensions"]["reason"], "files.not_found",
        "{again}"
    );
    let her_own = app.graphql_as(&ada, delete, json!({ "id": own })).await;
    assert_eq!(her_own["data"]["deleteFile"], true, "{her_own}");

    let response = app
        .graphql_as(
            &admin,
            "query($ada: UUID) {
                auditChanges(principal: $ada) {
                    edges { node { actorKind actorId action resource principalId changedAt } }
                }
            }",
            json!({ "ada": ada.id }),
        )
        .await;

    assert_eq!(response["errors"], Value::Null, "{response}");
    let edges = response["data"]["auditChanges"]["edges"]
        .as_array()
        .expect("edges");
    assert_eq!(edges.len(), 1, "the admin's deletion, once: {response}");
    let deletion = &edges[0]["node"];
    let at = changed_at(deletion);
    assert!(
        before <= at && at <= after,
        "{at:?} is on the app's clock, as the file went: {before:?} to {after:?}"
    );
    assert_eq!(
        deletion,
        &json!({
            "actorKind": "USER",
            "actorId": admin.id,
            "action": "files:DeleteFile",
            "resource": format!("urn:bento::files:file/{hers}"),
            "principalId": ada.id,
            "changedAt": deletion["changedAt"],
        })
    );
}

/// Places an order as `user`, and returns its id.
async fn place_order(app: &TestApp, user: &TestUser) -> String {
    let placed = app
        .post_as(user, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
    placed.body["id"].as_str().expect("an id").to_owned()
}

/// When an order says it was cancelled, as REST or GraphQL writes it.
fn cancelled_at(order: &Value) -> Timestamp {
    order["cancelledAt"]
        .as_str()
        .expect("a time")
        .parse()
        .expect("an RFC 3339 time")
}

#[tokio::test]
async fn the_one_list_says_who_cancelled_another_users_order_over_rest() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    let ada = app.sign_up("ada@example.com").await;
    let hers = place_order(&app, &ada).await;
    let own = place_order(&app, &ada).await;
    // So that the app's clock is not the system's.
    app.advance(TimeDelta::minutes(5));
    let cancel = |id: &str| format!("/api/v1/orders/{id}/cancel");

    let refused = app.post_empty_as(&support, &cancel(&hers)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{refused:?}");
    let before = app.now();
    let cancelled = app.post_empty_as(&admin, &cancel(&hers)).await;
    assert_eq!(cancelled.status, StatusCode::OK, "{cancelled:?}");
    let after = app.now();
    let again = app.post_empty_as(&admin, &cancel(&hers)).await;
    assert_eq!(again.status, StatusCode::CONFLICT, "{again:?}");
    assert_eq!(again.body["code"], "orders.already_cancelled");
    let her_own = app.post_empty_as(&ada, &cancel(&own)).await;
    assert_eq!(her_own.status, StatusCode::OK, "{her_own:?}");

    let about_ada = app
        .get_as(
            &admin,
            &format!("/api/v1/audit/changes?principal={}", ada.id),
        )
        .await;
    assert_eq!(about_ada.status, StatusCode::OK, "{about_ada:?}");
    let order = format!("urn:bento::orders:order/{hers}");
    assert_eq!(
        records(&about_ada.body["items"]),
        [record("USER", &admin, "orders:CancelOrder", &order, None)],
        "the admin's cancel of her order, once: neither support's refused cancel, nor the \
         one that found it cancelled, nor hers of her own order adds one"
    );
    let record = &about_ada.body["items"][0];
    assert_eq!(record["principalId"], json!(ada.id), "whose order it was");
    let at = changed_at(record);
    assert_eq!(
        at,
        cancelled_at(&cancelled.body),
        "when the order says it was cancelled"
    );
    assert!(
        before <= at && at <= after,
        "{at:?} is on the app's clock: {before:?} to {after:?}"
    );
    let by_resource = app
        .get_as(&admin, &format!("/api/v1/audit/changes?resource={order}"))
        .await;
    assert_eq!(by_resource.body["items"], about_ada.body["items"]);
}

#[tokio::test]
async fn the_one_list_says_who_cancelled_another_users_order_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let hers = place_order(&app, &ada).await;
    let own = place_order(&app, &ada).await;
    app.advance(TimeDelta::minutes(5));
    let cancel = "mutation($id: UUID!) { cancelOrder(id: $id) { status cancelledAt } }";

    let before = app.now();
    let cancelled = app.graphql_as(&admin, cancel, json!({ "id": hers })).await;
    assert_eq!(
        cancelled["data"]["cancelOrder"]["status"], "CANCELLED",
        "{cancelled}"
    );
    let after = app.now();
    let again = app.graphql_as(&admin, cancel, json!({ "id": hers })).await;
    assert_eq!(
        again["errors"][0]["extensions"]["reason"], "orders.already_cancelled",
        "{again}"
    );
    let her_own = app.graphql_as(&ada, cancel, json!({ "id": own })).await;
    assert_eq!(
        her_own["data"]["cancelOrder"]["status"], "CANCELLED",
        "{her_own}"
    );

    let response = app
        .graphql_as(
            &admin,
            "query($ada: UUID) {
                auditChanges(principal: $ada) {
                    edges { node { actorKind actorId action resource principalId changedAt } }
                }
            }",
            json!({ "ada": ada.id }),
        )
        .await;

    assert_eq!(response["errors"], Value::Null, "{response}");
    let edges = response["data"]["auditChanges"]["edges"]
        .as_array()
        .expect("edges");
    assert_eq!(edges.len(), 1, "the admin's cancel, once: {response}");
    let record = &edges[0]["node"];
    let at = changed_at(record);
    assert_eq!(
        at,
        cancelled_at(&cancelled["data"]["cancelOrder"]),
        "when the order says it was cancelled"
    );
    assert!(
        before <= at && at <= after,
        "{at:?} is on the app's clock: {before:?} to {after:?}"
    );
    assert_eq!(
        record,
        &json!({
            "actorKind": "USER",
            "actorId": admin.id,
            "action": "orders:CancelOrder",
            "resource": format!("urn:bento::orders:order/{hers}"),
            "principalId": ada.id,
            "changedAt": record["changedAt"],
        })
    );
}

#[tokio::test]
async fn the_one_list_says_who_retried_and_who_deleted_a_dead_job() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    // A job that can never succeed: its payload names no content.
    let doomed = NewJob::new(DELETE_CONTENT, &json!({ "key": "../etc" })).expect("a payload");
    let id = app.enqueue(doomed).await;
    assert_eq!(app.run_jobs().await, 1, "it dies of its one try");

    let retried = app
        .post_empty_as(&admin, &format!("/api/v1/jobs/dead/{id}/retry"))
        .await;
    assert_eq!(retried.status, StatusCode::ACCEPTED, "{retried:?}");
    assert_eq!(app.run_jobs().await, 1, "it dies again");
    let deleted = app
        .delete_as(&admin, &format!("/api/v1/jobs/dead/{id}"))
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");

    let dead_job = format!("urn:bento::jobs:dead-job/{id}");
    let about_it = app
        .get_as(
            &admin,
            &format!("/api/v1/audit/changes?resource={dead_job}"),
        )
        .await;
    assert_eq!(about_it.status, StatusCode::OK, "{about_it:?}");
    assert_eq!(
        records(&about_it.body["items"]),
        [
            record("USER", &admin, "jobs:DeleteDeadJob", &dead_job, None),
            record("USER", &admin, "jobs:RetryDeadJob", &dead_job, None),
        ]
    );
    assert_eq!(about_it.body["items"][0]["principalId"], Value::Null);
}
