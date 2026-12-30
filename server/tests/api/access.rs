//! Policies, roles, groups and who holds them, end to end: what the
//! built-in policies allow, and policies that admins write.

use axum::http::StatusCode;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{TestApp, TestResponse, TestUser, names};

/// The names, in order, of the built-in policies that
/// `server/built-ins.json` holds and `attached` says yes to, given the roles
/// that each is attached to. The test `built_ins` keeps that file in step
/// with what the modules ship, so a module's new policy is reviewed there
/// and listed nowhere else.
fn built_in_policies(attached: impl Fn(&[Value]) -> bool) -> Vec<String> {
    let built_ins: Value =
        serde_json::from_str(include_str!("../../built-ins.json")).expect("JSON");
    let modules = built_ins.as_object().expect("an entry for each module");
    let mut names: Vec<String> = modules
        .values()
        .flat_map(|module| module["policies"].as_array().expect("a list"))
        .filter(|policy| attached(policy["attachTo"].as_array().expect("a list")))
        .map(|policy| policy["name"].as_str().expect("a name").to_owned())
        .collect();
    names.sort();
    names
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
        ["admin", "anonymous", "authenticated", "service", "support"]
    );
    assert_eq!(
        roles.body[2],
        json!({
            // A built-in role's id comes from its name: it is the same
            // wherever the role is installed.
            "id": "719c65b9-28af-80f0-9d8b-a34b807095a1",
            "name": "authenticated",
            "description": "Every signed-in user holds it, without being given it.",
            "builtIn": true,
            "policies": built_in_policies(|roles| roles.contains(&json!("authenticated"))),
        })
    );
    let policies = app.get_as(&admin, "/api/v1/policies").await;
    assert_eq!(names(&policies.body), built_in_policies(|_| true));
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
    app.grant(
        &admin,
        "auditor",
        "ListEveryone",
        json!({ "Statement": { "Effect": "Allow", "Action": ["users:ListUsers", "users:GetUser"], "Resource": "urn:bento::users:user/*" } }),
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

    app.grant(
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
        "you may not perform users:ListUsers on urn:bento::users:user/*: a policy denies it"
    );
}

/// Whether a policy allows `user` to change their own password: if so, the
/// wrong one that this gives is what refuses them.
async fn may_change_password(app: &TestApp, user: &TestUser) -> bool {
    let new_password = Uuid::now_v7().to_string();
    let input = json!({ "currentPassword": "a wrong guess", "newPassword": new_password });
    let answer = app
        .post_as(user, "/api/v1/auth/change-password", input)
        .await;
    match answer.body["code"].as_str() {
        Some("identity.wrong_password") => true,
        Some("authorization.denied") => false,
        _ => panic!("{answer:?}"),
    }
}

/// Sends each request as the admin, and then starts the server again, as far
/// as it installs the built-in policies, which changes nothing.
async fn override_and_start_again(app: &TestApp, admin: &TestUser, requests: &[(&str, Value)]) {
    for (request, body) in requests {
        let answer = match request.split_once(' ').expect("a method and a path") {
            ("PUT", path) if body.is_null() => app.put_as(admin, path).await,
            ("PUT", path) => app.put_json_as(admin, path, body.clone()).await,
            (_, path) => app.delete_as(admin, path).await,
        };
        assert!(answer.status.is_success(), "{request}: {answer:?}");
    }
    let install = &app.modules().access.install_built_ins;
    let installed = install.execute().await.expect("the server starts");
    assert!(installed.is_empty(), "{installed:?}");
}

#[tokio::test]
async fn admins_override_a_default_policy_for_everyone_or_a_group_and_a_restart_keeps_it() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let may = async || {
        (
            may_change_password(&app, &ada).await,
            may_change_password(&app, &bob).await,
        )
    };
    assert_eq!(may().await, (true, true), "every user may by default");
    let by_default = "/api/v1/roles/authenticated/policies/IdentityUserSelfService";
    let member = format!("PUT /api/v1/groups/staff/members/{}", ada.id);

    let detach = format!("DELETE {by_default}");
    override_and_start_again(&app, &admin, &[(&detach, Value::Null)]).await;
    assert_eq!(may().await, (false, false), "taken from everyone");

    let to_a_group = [
        ("PUT /api/v1/groups/staff", json!({})),
        (&member, Value::Null),
        (
            "PUT /api/v1/groups/staff/policies/IdentityUserSelfService",
            Value::Null,
        ),
    ];
    override_and_start_again(&app, &admin, &to_a_group).await;
    assert_eq!(may().await, (true, false), "given to a group");

    let but_for_a_group = [
        (&*format!("PUT {by_default}"), Value::Null),
        (
            "PUT /api/v1/policies/PasswordsStayTheSame",
            json!({ "document": { "Statement": { "Effect": "Deny", "Action": "identity:ChangePassword", "Resource": "*" } } }),
        ),
        (
            "PUT /api/v1/groups/staff/policies/PasswordsStayTheSame",
            Value::Null,
        ),
    ];
    override_and_start_again(&app, &admin, &but_for_a_group).await;
    assert_eq!(may().await, (false, true), "denied to a group");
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

    app.grant(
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
    app.grant(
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
                "document": { "Statement": [
                    { "Effect": "Allow", "Action": "users:ListUsers", "Resource": "*" },
                    { "Effect": "Allow", "Action": "users:GetUser", "Resource": "*" }
                ] }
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
    let users = app
        .graphql_as(&ada, "{ users { nodes { email } } }", json!({}))
        .await;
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

/// The users the admin may list: `200` or `403` for `user`.
async fn lists_users(app: &TestApp, user: &TestUser) -> StatusCode {
    app.get_as(user, "/api/v1/users").await.status
}

#[tokio::test]
async fn a_group_gives_its_members_its_roles_and_policies_from_the_next_request() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let member = format!("/api/v1/groups/auditors/members/{}", ada.id);

    let created = app
        .put_json_as(
            &admin,
            "/api/v1/groups/auditors",
            json!({ "description": "Audits." }),
        )
        .await;
    assert_eq!(created.status, StatusCode::OK, "{created:?}");
    let id = created.body["id"].as_str().unwrap_or_default();
    assert!(Uuid::parse_str(id).is_ok(), "{created:?}");
    assert_eq!(
        created.body,
        json!({
            "id": id,
            "name": "auditors",
            "description": "Audits.",
            "roles": [],
            "policies": []
        })
    );
    let given = app
        .put_as(&admin, "/api/v1/groups/auditors/roles/support")
        .await;
    assert_eq!(given.status, StatusCode::NO_CONTENT, "{given:?}");
    assert_eq!(lists_users(&app, &ada).await, StatusCode::FORBIDDEN);

    assert_eq!(
        app.put_as(&admin, &member).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        lists_users(&app, &ada).await,
        StatusCode::OK,
        "with the same access token"
    );

    let taken = app
        .delete_as(&admin, "/api/v1/groups/auditors/roles/support")
        .await;
    assert_eq!(taken.status, StatusCode::NO_CONTENT);
    assert_eq!(lists_users(&app, &ada).await, StatusCode::FORBIDDEN);
    let policy = app
        .put_json_as(
            &admin,
            "/api/v1/policies/ListEveryone",
            json!({ "document": { "Statement": { "Effect": "Allow", "Action": ["users:ListUsers", "users:GetUser"], "Resource": "*" } } }),
        )
        .await;
    assert_eq!(policy.status, StatusCode::OK, "{policy:?}");
    let attached = app
        .put_as(&admin, "/api/v1/groups/auditors/policies/ListEveryone")
        .await;
    assert_eq!(attached.status, StatusCode::NO_CONTENT);
    assert_eq!(lists_users(&app, &ada).await, StatusCode::OK);
    let groups = app.get_as(&admin, "/api/v1/groups").await;
    assert_eq!(
        groups.body,
        json!([{
            "id": id,
            "name": "auditors",
            "description": "Audits.",
            "roles": [],
            "policies": ["ListEveryone"]
        }]),
        "the group keeps its id"
    );
    let in_use = app.delete_as(&admin, "/api/v1/policies/ListEveryone").await;
    assert_eq!(in_use.status, StatusCode::CONFLICT);
    assert_eq!(in_use.body["code"], "access.policy_in_use");

    assert_eq!(
        app.delete_as(&admin, &member).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(lists_users(&app, &ada).await, StatusCode::FORBIDDEN);
    app.put_as(&admin, &member).await;
    let deleted = app.delete_as(&admin, "/api/v1/groups/auditors").await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(lists_users(&app, &ada).await, StatusCode::FORBIDDEN);
    assert_eq!(
        app.delete_as(&admin, "/api/v1/policies/ListEveryone")
            .await
            .status,
        StatusCode::NO_CONTENT,
        "its attachments went with the group"
    );
}

#[tokio::test]
async fn a_policy_attached_to_a_user_applies_to_them_alone() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let own = format!("/api/v1/users/{}/policies/ListEveryone", ada.id);
    app.put_json_as(
        &admin,
        "/api/v1/policies/ListEveryone",
        json!({ "document": { "Statement": { "Effect": "Allow", "Action": ["users:ListUsers", "users:GetUser"], "Resource": "*" } } }),
    )
    .await;

    let attached = app.put_as(&admin, &own).await;

    assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    assert_eq!(lists_users(&app, &ada).await, StatusCode::OK);
    assert_eq!(lists_users(&app, &bob).await, StatusCode::FORBIDDEN);
    let listed = app
        .get_as(&ada, &format!("/api/v1/users/{}/policies", ada.id))
        .await;
    assert_eq!(names(&listed.body), ["ListEveryone"]);
    let detached = app.delete_as(&admin, &own).await;
    assert_eq!(detached.status, StatusCode::NO_CONTENT);
    assert_eq!(lists_users(&app, &ada).await, StatusCode::FORBIDDEN);
    let to_self = app
        .put_as(
            &ada,
            &format!("/api/v1/users/{}/policies/AdministratorAccess", ada.id),
        )
        .await;
    assert_eq!(
        to_self.status,
        StatusCode::FORBIDDEN,
        "no promoting yourself"
    );
}

#[tokio::test]
async fn listing_users_needs_the_right_to_read_them() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let callers = app
        .list_callers(&admin, "users:ListUsers", "users:GetUser")
        .await;
    let (uri, query) = ("/api/v1/users", "{ users { nodes { email } } }");

    let (rest, graphql) = app.list_as(&callers.reading, uri, query).await;
    assert_eq!(rest.status, StatusCode::OK, "{rest:?}");
    assert!(graphql.get("errors").is_none(), "{graphql}");
    assert_eq!(
        rest.body["items"].as_array().map(Vec::len),
        Some(4),
        "the admin and the three callers: {rest:?}"
    );
    assert_eq!(
        graphql["data"]["users"]["nodes"].as_array().map(Vec::len),
        Some(4),
        "{graphql}"
    );
    for (caller, why) in [
        (&callers.listing, "no policy allows it"),
        (&callers.denied_reading, "a policy denies it"),
    ] {
        let (rest, graphql) = app.list_as(caller, uri, query).await;
        let refusal =
            format!("you may not perform users:GetUser on urn:bento::users:user/*: {why}");
        assert_eq!(
            rest.status,
            StatusCode::FORBIDDEN,
            "{}: {rest:?}",
            caller.email
        );
        assert_eq!(rest.body["code"], "authorization.denied");
        assert_eq!(rest.body["detail"], refusal, "it names no user");
        assert_eq!(
            graphql["errors"][0]["extensions"]["code"], "FORBIDDEN",
            "{}: {graphql}",
            caller.email
        );
        assert_eq!(graphql["errors"][0]["message"], refusal);
    }
}

#[tokio::test]
async fn listing_policies_needs_the_right_to_read_them() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let callers = app
        .list_callers(&admin, "access:ListPolicies", "access:GetPolicy")
        .await;
    let (uri, query) = ("/api/v1/policies", "{ policies { name } }");

    let (rest, graphql) = app.list_as(&callers.reading, uri, query).await;
    assert_eq!(rest.status, StatusCode::OK, "{rest:?}");
    assert!(graphql.get("errors").is_none(), "{graphql}");
    let listed = names(&rest.body);
    assert!(
        listed.contains(&"AdministratorAccess") && listed.contains(&"reading"),
        "the built-in policies and the callers': {listed:?}"
    );
    assert_eq!(names(&graphql["data"]["policies"]), listed);
    for (caller, why) in [
        (&callers.listing, "no policy allows it"),
        (&callers.denied_reading, "a policy denies it"),
    ] {
        let (rest, graphql) = app.list_as(caller, uri, query).await;
        let refusal =
            format!("you may not perform access:GetPolicy on urn:bento::access:policy/*: {why}");
        assert_eq!(
            rest.status,
            StatusCode::FORBIDDEN,
            "{}: {rest:?}",
            caller.email
        );
        assert_eq!(rest.body["code"], "authorization.denied");
        assert_eq!(rest.body["detail"], refusal, "it names no policy");
        assert_eq!(
            graphql["errors"][0]["extensions"]["code"], "FORBIDDEN",
            "{}: {graphql}",
            caller.email
        );
        assert_eq!(graphql["errors"][0]["message"], refusal);
    }
}

#[tokio::test]
async fn a_user_who_may_not_list_users_is_refused_as_the_tour_shows() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let refused = app.get_as(&ada, "/api/v1/users").await;

    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(
        refused.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(
        refused.body,
        json!({
            "type": "about:blank",
            "title": "Forbidden",
            "status": 403,
            "detail": "you may not perform users:ListUsers on urn:bento::users:user/*: no policy allows it",
            "code": "authorization.denied"
        }),
        "docs/guides/try-the-api.md shows this answer: the list action is asked first"
    );
}

#[tokio::test]
async fn users_see_their_own_groups_and_policies_only() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    app.put_json_as(&admin, "/api/v1/groups/ops", json!({}))
        .await;
    app.put_as(&admin, &format!("/api/v1/groups/ops/members/{}", ada.id))
        .await;

    let groups = app
        .get_as(&ada, &format!("/api/v1/users/{}/groups", ada.id))
        .await;
    let policies = app
        .get_as(&ada, &format!("/api/v1/users/{}/policies", ada.id))
        .await;

    assert_eq!(groups.status, StatusCode::OK);
    assert_eq!(names(&groups.body), ["ops"]);
    assert_eq!(policies.body, json!([]));
    for uri in [
        format!("/api/v1/users/{}/groups", admin.id),
        format!("/api/v1/users/{}/policies", admin.id),
        "/api/v1/groups".to_owned(),
        "/api/v1/groups/ops/members".to_owned(),
    ] {
        let response = app.get_as(&ada, &uri).await;
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{uri}");
    }
}

#[tokio::test]
async fn group_members_are_listed_a_page_at_a_time_newest_first() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    app.put_json_as(&admin, "/api/v1/groups/ops", json!({}))
        .await;
    let mut added = Vec::new();
    for email in ["ada@example.com", "bob@example.com", "cy@example.com"] {
        let user = app.sign_up(email).await;
        let response = app
            .put_as(&admin, &format!("/api/v1/groups/ops/members/{}", user.id))
            .await;
        assert_eq!(response.status, StatusCode::NO_CONTENT);
        added.push(user.id.to_string());
    }

    let first = app
        .get_as(&admin, "/api/v1/groups/ops/members?limit=2")
        .await;
    let next = first.body["nextCursor"].as_str().expect("a next page");
    let second = app
        .get_as(
            &admin,
            &format!("/api/v1/groups/ops/members?limit=2&after={next}"),
        )
        .await;

    assert_eq!(first.status, StatusCode::OK, "{first:?}");
    let ids = |page: &Value| -> Vec<String> {
        page["items"]
            .as_array()
            .expect("items")
            .iter()
            .map(|member| member["id"].as_str().expect("an id").to_owned())
            .collect()
    };
    let mut all = ids(&first.body);
    all.extend(ids(&second.body));
    added.reverse();
    assert_eq!(all, added, "the most recently added first");
    assert!(first.body["items"][0]["addedAt"].is_string());
    assert_eq!(second.body["nextCursor"], json!(null), "the last page");
}

#[tokio::test]
async fn unknown_groups_and_implicit_roles_are_refused() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    app.put_json_as(&admin, "/api/v1/groups/ops", json!({}))
        .await;

    for (uri, status, code) in [
        (
            format!("/api/v1/groups/nobody/members/{}", ada.id),
            StatusCode::NOT_FOUND,
            "access.unknown_group",
        ),
        (
            format!("/api/v1/groups/ops/members/{}", Uuid::now_v7()),
            StatusCode::NOT_FOUND,
            "access.unknown_principal",
        ),
        (
            "/api/v1/groups/ops/roles/wizard".to_owned(),
            StatusCode::NOT_FOUND,
            "access.unknown_role",
        ),
        (
            "/api/v1/groups/ops/roles/anonymous".to_owned(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "access.implicit_role",
        ),
        (
            "/api/v1/groups/ops/policies/Missing".to_owned(),
            StatusCode::NOT_FOUND,
            "access.unknown_policy",
        ),
        (
            format!("/api/v1/users/{}/policies/Missing", ada.id),
            StatusCode::NOT_FOUND,
            "access.unknown_policy",
        ),
    ] {
        let response = app.put_as(&admin, &uri).await;
        assert_eq!(response.status, status, "{uri}: {response:?}");
        assert_eq!(response.body["code"], code, "{uri}");
    }
    let invalid = app
        .put_json_as(&admin, "/api/v1/groups/On-Call", json!({}))
        .await;
    assert_eq!(invalid.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(invalid.body["code"], "access.invalid_group_name");
}

#[tokio::test]
async fn groups_and_user_policies_are_managed_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let written = app
        .graphql_as(
            &admin,
            r#"mutation($id: UUID!, $document: JSON!) {
                putPolicy(name: "ListEveryone", input: { description: "Lists users.", document: $document }) { name }
                putGroup(name: "auditors", input: { description: "Audits." }) { name roles }
                assignGroupRole(group: "auditors", role: "support")
                attachGroupPolicy(group: "auditors", policy: "ListEveryone")
                addGroupMember(group: "auditors", memberId: $id)
                attachUserPolicy(userId: $id, policy: "ListEveryone")
            }"#,
            json!({
                "id": ada.id,
                "document": { "Statement": { "Effect": "Allow", "Action": "users:ListUsers", "Resource": "*" } }
            }),
        )
        .await;
    assert!(written.get("errors").is_none(), "{written}");
    assert_eq!(
        written["data"]["putGroup"],
        json!({ "name": "auditors", "roles": [] })
    );

    let read = app
        .graphql_as(
            &admin,
            r#"query($id: UUID!) {
                groups { name roles policies }
                groupMembers(group: "auditors", first: 1) { nodes { id addedAt } pageInfo { hasNextPage } }
                userGroups(userId: $id) { name }
                userPolicies(userId: $id) { name }
            }"#,
            json!({ "id": ada.id }),
        )
        .await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(
        read["data"]["groups"],
        json!([{ "name": "auditors", "roles": ["support"], "policies": ["ListEveryone"] }])
    );
    assert_eq!(
        read["data"]["groupMembers"]["nodes"][0]["id"],
        json!(ada.id)
    );
    assert_eq!(
        read["data"]["groupMembers"]["pageInfo"]["hasNextPage"],
        false
    );
    assert_eq!(read["data"]["userGroups"][0]["name"], "auditors");
    assert_eq!(read["data"]["userPolicies"][0]["name"], "ListEveryone");

    let undone = app
        .graphql_as(
            &admin,
            r#"mutation($id: UUID!) {
                detachUserPolicy(userId: $id, policy: "ListEveryone")
                removeGroupMember(group: "auditors", memberId: $id)
                revokeGroupRole(group: "auditors", role: "support")
                detachGroupPolicy(group: "auditors", policy: "ListEveryone")
                deleteGroup(name: "auditors")
            }"#,
            json!({ "id": ada.id }),
        )
        .await;
    assert!(undone.get("errors").is_none(), "{undone}");
    assert_eq!(lists_users(&app, &ada).await, StatusCode::FORBIDDEN);
    let refused = app
        .graphql_as(
            &ada,
            "mutation { putGroup(name: \"mine\", input: {}) { name } }",
            json!({}),
        )
        .await;
    assert_eq!(
        refused["errors"][0]["extensions"]["code"], "FORBIDDEN",
        "{refused}"
    );
}

/// Somebody who got the role `admin`, however they got it, while the settings
/// list who may be an admin, and not them (ADR 0183).
#[tokio::test]
async fn whoever_the_settings_do_not_list_is_no_admin_whatever_role_they_have() {
    let app = TestApp::with_admins([Uuid::now_v7()]).await;
    let ada = app.sign_up("ada@example.com").await;
    let mallory = app.admin("mallory@example.com").await;
    let everything = json!({ "description": "", "document": { "Statement": {
        "Effect": "Allow", "Action": "*", "Resource": "*"
    } } });

    let refused = |response: &TestResponse| {
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{response:?}");
        assert_eq!(response.body["code"], "authorization.denied");
    };
    let own = format!("/api/v1/users/{}/roles", mallory.id);
    assert_eq!(
        names(&app.get_as(&mallory, &own).await.body),
        ["admin"],
        "the role is there"
    );
    for everybodys in ["/api/v1/users", "/api/v1/audit/changes", "/api/v1/policies"] {
        refused(&app.get_as(&mallory, everybodys).await);
    }
    let policy = "/api/v1/policies/Mine";
    refused(&app.put_json_as(&mallory, policy, everything.clone()).await);
    let role = format!("/api/v1/users/{}/roles/admin", ada.id);
    refused(&app.put_as(&mallory, &role).await);
    let accounts = "/api/v1/service-accounts";
    refused(
        &app.post_as(
            &mallory,
            accounts,
            json!({ "name": "mine", "description": "" }),
        )
        .await,
    );

    for asked in [
        "{ users { nodes { email } } }",
        "{ policies { name } }",
        "mutation($id: UUID!) { assignRole(userId: $id, role: \"admin\") }",
        "mutation($document: JSON!) {
            putPolicy(name: \"Mine\", input: { description: \"\", document: $document }) { name }
        }",
    ] {
        let variables = json!({ "id": ada.id, "document": everything["document"] });
        let answer = app.graphql_as(&mallory, asked, variables).await;
        let error = &answer["errors"][0]["extensions"]["code"];
        assert_eq!(error, "FORBIDDEN", "{asked}: {answer}");
    }

    // What everybody has, they still have.
    let own = format!("/api/v1/users/{}", mallory.id);
    assert_eq!(app.get_as(&mallory, &own).await.status, StatusCode::OK);
    let own = json!({ "totalCents": 1500 });
    let order = app.post_as(&mallory, "/api/v1/orders", own).await;
    assert_eq!(order.status, StatusCode::CREATED, "{order:?}");
}
