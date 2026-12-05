//! Policies, roles and who holds them, end to end: what the built-in
//! policies allow, and policies that admins write.

use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{TestApp, TestUser};

fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .expect("a list")
        .iter()
        .filter_map(|item| item["name"].as_str())
        .collect()
}

/// Creates a policy as `admin` and attaches it to `role`, creating the
/// role if needed.
async fn grant(app: &TestApp, admin: &TestUser, role: &str, policy: &str, document: Value) {
    let put = app
        .put_json_as(
            admin,
            &format!("/api/v1/policies/{policy}"),
            json!({ "description": "Test policy.", "document": document }),
        )
        .await;
    assert_eq!(put.status, StatusCode::OK, "{put:?}");
    let roles = app.get_as(admin, "/api/v1/roles").await;
    if !names(&roles.body).contains(&role) {
        let created = app
            .put_json_as(admin, &format!("/api/v1/roles/{role}"), json!({}))
            .await;
        assert_eq!(created.status, StatusCode::OK, "{created:?}");
    }
    let attached = app
        .put_as(admin, &format!("/api/v1/roles/{role}/policies/{policy}"))
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
}

#[tokio::test]
async fn admins_see_every_role_and_policy_and_nobody_else_does() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let roles = app.get_as(&admin, "/api/v1/roles").await;
    assert_eq!(roles.status, StatusCode::OK);
    assert_eq!(
        names(&roles.body),
        ["admin", "anonymous", "authenticated", "support"]
    );
    assert_eq!(
        roles.body[2],
        json!({
            "name": "authenticated",
            "description": "Every signed-in user holds it, without being given it.",
            "builtIn": true,
            "policies": ["AccessSelfService", "OrdersSelfService", "UsersSelfService"]
        })
    );
    let policies = app.get_as(&admin, "/api/v1/policies").await;
    assert_eq!(
        names(&policies.body),
        [
            "AccessReadOnlyAccess",
            "AccessSelfService",
            "AdministratorAccess",
            "OrdersFullAccess",
            "OrdersReadOnlyAccess",
            "OrdersSelfService",
            "UsersReadOnlyAccess",
            "UsersSelfService"
        ]
    );
    let administrator = app
        .get_as(&admin, "/api/v1/policies/AdministratorAccess")
        .await;
    assert_eq!(
        administrator.body["document"],
        json!({
            "Version": "2012-10-17",
            "Statement": [{ "Sid": "Everything", "Effect": "Allow", "Action": "*", "Resource": "*" }]
        })
    );

    for uri in [
        "/api/v1/roles",
        "/api/v1/policies",
        "/api/v1/policies/AdministratorAccess",
    ] {
        assert_eq!(
            app.get_as(&ada, uri).await.status,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
        assert_eq!(app.get(uri).await.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
}

#[tokio::test]
async fn users_see_their_own_roles_only() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let own = app
        .get_as(&ada, &format!("/api/v1/users/{}/roles", ada.id))
        .await;
    assert_eq!(own.status, StatusCode::OK);
    assert_eq!(own.body, json!([]));

    let others = app
        .get_as(&ada, &format!("/api/v1/users/{}/roles", admin.id))
        .await;
    assert_eq!(others.status, StatusCode::FORBIDDEN);
    assert_eq!(others.body["code"], "authorization.denied");
}

#[tokio::test]
async fn a_role_applies_from_the_next_request() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let support = format!("/api/v1/users/{}/roles/support", ada.id);
    assert_eq!(
        app.get_as(&ada, "/api/v1/users").await.status,
        StatusCode::FORBIDDEN
    );

    let granted = app.put_as(&admin, &support).await;
    assert_eq!(granted.status, StatusCode::NO_CONTENT, "{granted:?}");
    assert_eq!(
        app.get_as(&ada, "/api/v1/users").await.status,
        StatusCode::OK,
        "with the same access token"
    );

    let revoked = app.delete_as(&admin, &support).await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.get_as(&ada, "/api/v1/users").await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn unknown_and_implicit_roles_and_unknown_users_are_refused() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    for (uri, status, code) in [
        (
            format!("/api/v1/users/{}/roles/wizard", ada.id),
            StatusCode::NOT_FOUND,
            "access.unknown_role",
        ),
        (
            format!("/api/v1/users/{}/roles/support", Uuid::now_v7()),
            StatusCode::NOT_FOUND,
            "access.unknown_user",
        ),
        (
            format!("/api/v1/users/{}/roles/Wizard", ada.id),
            StatusCode::UNPROCESSABLE_ENTITY,
            "access.invalid_role_name",
        ),
        (
            format!("/api/v1/users/{}/roles/authenticated", ada.id),
            StatusCode::UNPROCESSABLE_ENTITY,
            "access.implicit_role",
        ),
    ] {
        let response = app.put_as(&admin, &uri).await;
        assert_eq!(response.status, status, "{uri}");
        assert_eq!(response.body["code"], code, "{uri}");
    }

    let not_admin = app
        .put_as(&ada, &format!("/api/v1/users/{}/roles/admin", ada.id))
        .await;
    assert_eq!(
        not_admin.status,
        StatusCode::FORBIDDEN,
        "no promoting yourself"
    );
}

#[tokio::test]
async fn policies_admins_write_apply_at_once_and_a_deny_wins() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    grant(
        &app,
        &admin,
        "auditor",
        "ListEveryone",
        json!({ "Statement": { "Effect": "Allow", "Action": "users:ListUsers", "Resource": "users:user/*" } }),
    )
    .await;
    let assigned = app
        .put_as(&admin, &format!("/api/v1/users/{}/roles/auditor", ada.id))
        .await;
    assert_eq!(assigned.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.get_as(&ada, "/api/v1/users").await.status,
        StatusCode::OK
    );

    grant(
        &app,
        &admin,
        "auditor",
        "NoListing",
        json!({ "Statement": { "Effect": "Deny", "Action": "users:List*", "Resource": "*" } }),
    )
    .await;

    let denied = app.get_as(&ada, "/api/v1/users").await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN);
    assert_eq!(
        denied.body["detail"],
        "you may not perform users:ListUsers on users:user/*: a policy denies it"
    );
}

#[tokio::test]
async fn policies_are_checked_when_they_are_written() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let put = |document: Value| {
        app.put_json_as(
            &admin,
            "/api/v1/policies/Mistakes",
            json!({ "document": document }),
        )
    };

    let typo = put(
        json!({ "Statement": [{ "Effect": "Allow", "Action": "users:GetUsr", "Resource": "*" }] }),
    )
    .await;
    let grammar =
        put(json!({ "Statement": [{ "Effect": "Permit", "Action": "*", "Resource": "*" }] })).await;
    let key = put(json!({ "Statement": [{
        "Effect": "Deny",
        "Action": "*",
        "Resource": "*",
        "Condition": { "StringEquals": { "users:Unknown": "x" } }
    }] }))
    .await;

    for response in [&typo, &grammar, &key] {
        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{response:?}"
        );
        assert_eq!(response.body["code"], "access.invalid_policy");
    }
    let detail = |response: &crate::support::TestResponse| {
        response.body["detail"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert!(
        detail(&typo).contains("Statement[0]: the action \"users:GetUsr\" matches no action"),
        "{typo:?}"
    );
    assert!(
        detail(&grammar).contains("Statement[0].Effect must be"),
        "{grammar:?}"
    );
    assert!(
        detail(&key).contains("unknown condition key \"users:Unknown\""),
        "{key:?}"
    );
}

#[tokio::test]
async fn built_in_roles_and_policies_and_policies_in_use_are_kept() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let anything = json!({ "document": { "Statement": { "Effect": "Allow", "Action": "*", "Resource": "*" } } });

    let policy = app
        .put_json_as(&admin, "/api/v1/policies/AdministratorAccess", anything)
        .await;
    let role = app.delete_as(&admin, "/api/v1/roles/support").await;
    let in_use = app
        .delete_as(&admin, "/api/v1/policies/AdministratorAccess")
        .await;

    assert_eq!(policy.status, StatusCode::CONFLICT);
    assert_eq!(policy.body["code"], "access.built_in_policy");
    assert_eq!(role.status, StatusCode::CONFLICT);
    assert_eq!(role.body["code"], "access.built_in_role");
    assert_eq!(in_use.status, StatusCode::CONFLICT);
    assert_eq!(in_use.body["code"], "access.built_in_policy");

    grant(
        &app,
        &admin,
        "auditor",
        "Audit",
        json!({ "Statement": { "Effect": "Allow", "Action": "users:ListUsers", "Resource": "*" } }),
    )
    .await;
    let attached = app.delete_as(&admin, "/api/v1/policies/Audit").await;
    assert_eq!(attached.status, StatusCode::CONFLICT);
    assert_eq!(attached.body["code"], "access.policy_in_use");
    let deleted_role = app.delete_as(&admin, "/api/v1/roles/auditor").await;
    assert_eq!(deleted_role.status, StatusCode::NO_CONTENT);
    let deleted_policy = app.delete_as(&admin, "/api/v1/policies/Audit").await;
    assert_eq!(deleted_policy.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn the_anonymous_role_opens_an_action_to_callers_without_a_token() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    assert_eq!(
        app.get("/api/v1/users").await.status,
        StatusCode::UNAUTHORIZED
    );

    let attached = app
        .put_as(
            &admin,
            "/api/v1/roles/anonymous/policies/UsersReadOnlyAccess",
        )
        .await;

    assert_eq!(attached.status, StatusCode::NO_CONTENT);
    assert_eq!(app.get("/api/v1/users").await.status, StatusCode::OK);
}

#[tokio::test]
async fn conditions_can_test_where_the_request_comes_from() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    grant(
        &app,
        &admin,
        "support",
        "SupportFromTheOffice",
        json!({ "Statement": {
            "Effect": "Deny",
            "Action": "users:*",
            "Resource": "*",
            "Condition": { "NotIpAddress": { "request:SourceIp": "10.0.0.0/8" } }
        } }),
    )
    .await;

    let office = app.get_as_from(&support, "/api/v1/users", "10.1.2.3").await;
    let elsewhere = app
        .get_as_from(&support, "/api/v1/users", "203.0.113.7")
        .await;
    let unknown = app.get_as(&support, "/api/v1/users").await;

    assert_eq!(office.status, StatusCode::OK);
    assert_eq!(elsewhere.status, StatusCode::FORBIDDEN);
    assert_eq!(
        unknown.status,
        StatusCode::FORBIDDEN,
        "NotIpAddress holds when the address is unknown"
    );
}

#[tokio::test]
async fn policies_and_roles_are_managed_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let written = app
        .graphql_as(
            &admin,
            r#"mutation($id: UUID!, $document: JSON!) {
                putPolicy(name: "ListEveryone", input: { description: "Lists users.", document: $document }) { name builtIn document }
                putRole(name: "auditor", input: { description: "Audits." }) { name }
                attachRolePolicy(role: "auditor", policy: "ListEveryone")
                assignRole(userId: $id, role: "auditor")
            }"#,
            json!({
                "id": ada.id,
                "document": { "Statement": { "Effect": "Allow", "Action": "users:ListUsers", "Resource": "*" } }
            }),
        )
        .await;
    assert!(written.get("errors").is_none(), "{written}");
    assert_eq!(written["data"]["putPolicy"]["builtIn"], false);
    assert_eq!(
        written["data"]["putPolicy"]["document"]["Statement"][0]["Action"],
        "users:ListUsers"
    );

    let read = app
        .graphql_as(
            &admin,
            r#"query($id: UUID!) {
                roles { name builtIn policies }
                policy(name: "ListEveryone") { description }
                missing: policy(name: "Nope") { name }
                userRoles(userId: $id) { name }
            }"#,
            json!({ "id": ada.id }),
        )
        .await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(
        read["data"]["roles"][2],
        json!({ "name": "auditor", "builtIn": false, "policies": ["ListEveryone"] }),
        "admin, anonymous, auditor, ..."
    );
    assert_eq!(read["data"]["policy"]["description"], "Lists users.");
    assert_eq!(read["data"]["missing"], Value::Null);
    assert_eq!(read["data"]["userRoles"][0]["name"], "auditor");
    let users = app.graphql_as(&ada, "{ users { email } }", json!({})).await;
    assert!(users.get("errors").is_none(), "{users}");

    let refused = app
        .graphql_as(
            &ada,
            "mutation($id: UUID!) { revokeRole(userId: $id, role: \"auditor\") }",
            json!({ "id": ada.id }),
        )
        .await;
    assert_eq!(
        refused["errors"][0]["extensions"]["code"], "FORBIDDEN",
        "{refused}"
    );
}
