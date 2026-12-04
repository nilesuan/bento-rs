//! Roles and permissions, end to end.

use axum::http::StatusCode;
use serde_json::json;
use uuid::Uuid;

use crate::support::TestApp;

#[tokio::test]
async fn only_role_managers_see_every_role() {
    let app = TestApp::in_memory();
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let roles = app.get_as(&admin, "/api/v1/roles").await;
    assert_eq!(roles.status, StatusCode::OK);
    let names: Vec<&str> = roles
        .body
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|role| role["name"].as_str())
        .collect();
    assert_eq!(names, ["admin", "support"]);

    assert_eq!(
        app.get_as(&ada, "/api/v1/roles").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/v1/roles").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn users_see_their_own_roles_only() {
    let app = TestApp::in_memory();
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
}

#[tokio::test]
async fn a_role_applies_from_the_next_access_token() {
    let app = TestApp::in_memory();
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;
    let support = format!("/api/v1/users/{}/roles/support", ada.id);

    let granted = app.put_as(&admin, &support).await;
    assert_eq!(granted.status, StatusCode::NO_CONTENT, "{granted:?}");
    assert_eq!(
        app.get_as(&ada, "/api/v1/users").await.status,
        StatusCode::FORBIDDEN,
        "the current token predates the role"
    );
    let ada = app.refresh(&ada).await;
    assert_eq!(
        app.get_as(&ada, "/api/v1/users").await.status,
        StatusCode::OK
    );

    let revoked = app.delete_as(&admin, &support).await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT);
    let ada = app.refresh(&ada).await;
    assert_eq!(
        app.get_as(&ada, "/api/v1/users").await.status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn unknown_roles_and_users_are_refused() {
    let app = TestApp::in_memory();
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let role = app
        .put_as(&admin, &format!("/api/v1/users/{}/roles/wizard", ada.id))
        .await;
    assert_eq!(role.status, StatusCode::NOT_FOUND);
    assert_eq!(role.body["code"], "access.unknown_role");

    let user = app
        .put_as(
            &admin,
            &format!("/api/v1/users/{}/roles/support", Uuid::now_v7()),
        )
        .await;
    assert_eq!(user.status, StatusCode::NOT_FOUND);
    assert_eq!(user.body["code"], "access.unknown_user");

    let name = app
        .put_as(&admin, &format!("/api/v1/users/{}/roles/Wizard", ada.id))
        .await;
    assert_eq!(name.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(name.body["code"], "access.invalid_role_name");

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
async fn roles_are_managed_over_graphql_too() {
    let app = TestApp::in_memory();
    let ada = app.sign_up("ada@example.com").await;
    let admin = app.admin("admin@example.com").await;

    let assigned = app
        .graphql_as(
            &admin,
            "mutation($id: UUID!) { assignRole(userId: $id, role: \"support\") }",
            json!({ "id": ada.id }),
        )
        .await;
    assert_eq!(assigned["data"]["assignRole"], true, "{assigned}");

    let read = app
        .graphql_as(
            &admin,
            "query($id: UUID!) { roles { name grants } userRoles(userId: $id) { name } }",
            json!({ "id": ada.id }),
        )
        .await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(read["data"]["roles"][0]["grants"], json!(["*"]));
    assert_eq!(read["data"]["userRoles"][0]["name"], "support");

    let revoked = app
        .graphql_as(
            &ada,
            "mutation($id: UUID!) { revokeRole(userId: $id, role: \"support\") }",
            json!({ "id": ada.id }),
        )
        .await;
    assert_eq!(
        revoked["errors"][0]["extensions"]["code"], "FORBIDDEN",
        "{revoked}"
    );
}
