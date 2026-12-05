//! Feature flags over REST and GraphQL: every feature is off until an admin
//! turns it on, for everyone, some users or a share of them, and a feature
//! that is off does not exist for the caller. `orders:Reorder` is the
//! example.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::support::{TestApp, TestResponse, TestUser};

const REORDER: &str = "/api/v1/features/orders:Reorder";

/// Places an order as `user` and returns its id.
async fn place_order(app: &TestApp, user: &TestUser) -> String {
    let response = app
        .post_as(user, "/api/v1/orders", json!({ "totalCents": 1_250 }))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{response:?}");
    response.body["id"].as_str().expect("an id").to_owned()
}

async fn reorder(app: &TestApp, user: &TestUser, order: &str) -> TestResponse {
    app.post_empty_as(user, &format!("/api/v1/orders/{order}/reorder"))
        .await
}

async fn enabled_for(app: &TestApp, user: Option<&TestUser>) -> Value {
    let response = match user {
        Some(user) => app.get_as(user, "/api/v1/features/enabled").await,
        None => app.get("/api/v1/features/enabled").await,
    };
    assert_eq!(response.status, StatusCode::OK, "{response:?}");
    response.body
}

#[tokio::test]
async fn a_feature_is_off_until_an_admin_turns_it_on() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let order = place_order(&app, &ada).await;

    let off = reorder(&app, &ada, &order).await;
    assert_eq!(off.status, StatusCode::NOT_FOUND, "{off:?}");
    assert_eq!(off.body["code"], "feature.unavailable");
    assert_eq!(enabled_for(&app, Some(&ada)).await, json!([]));
    let listed = app.get_as(&admin, "/api/v1/features").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    assert_eq!(listed.body[0]["name"], "orders:Reorder");
    assert!(listed.body[0]["description"].is_string());
    assert_eq!(
        listed.body[0]["rollout"],
        json!({ "everyone": false, "percent": 0, "users": [] })
    );
    assert_eq!(listed.body[0]["updatedAt"], Value::Null);

    let on = app
        .put_json_as(&admin, REORDER, json!({ "everyone": true }))
        .await;
    assert_eq!(on.status, StatusCode::OK, "{on:?}");
    assert_eq!(
        on.body["rollout"],
        json!({ "everyone": true, "percent": 0, "users": [] })
    );
    assert_eq!(on.body["updatedBy"], admin.id.as_str());
    assert!(on.body["updatedAt"].is_string());

    let again = reorder(&app, &ada, &order).await;
    assert_eq!(again.status, StatusCode::CREATED, "{again:?}");
    assert_eq!(again.body["totalCents"], 1_250);
    assert_eq!(again.body["customerId"], ada.id.as_str());
    assert_ne!(again.body["id"], order.as_str());
    assert_eq!(
        enabled_for(&app, Some(&ada)).await,
        json!(["orders:Reorder"])
    );
    assert_eq!(enabled_for(&app, None).await, json!(["orders:Reorder"]));

    let off_again = app.put_json_as(&admin, REORDER, json!({})).await;
    assert_eq!(off_again.status, StatusCode::OK, "{off_again:?}");
    assert_eq!(
        reorder(&app, &ada, &order).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(enabled_for(&app, Some(&ada)).await, json!([]));
}

#[tokio::test]
async fn a_feature_can_be_on_for_some_users_or_a_share_of_them() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let (adas, bobs) = (place_order(&app, &ada).await, place_order(&app, &bob).await);

    let named = app
        .put_json_as(&admin, REORDER, json!({ "users": [ada.id] }))
        .await;
    assert_eq!(named.status, StatusCode::OK, "{named:?}");
    assert_eq!(reorder(&app, &ada, &adas).await.status, StatusCode::CREATED);
    let refused = reorder(&app, &bob, &bobs).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND);
    assert_eq!(refused.body["code"], "feature.unavailable");
    assert_eq!(enabled_for(&app, Some(&bob)).await, json!([]));

    // Every signed-in user, but no one who is not signed in.
    let all_users = app
        .put_json_as(&admin, REORDER, json!({ "percent": 100 }))
        .await;
    assert_eq!(all_users.status, StatusCode::OK, "{all_users:?}");
    assert_eq!(reorder(&app, &bob, &bobs).await.status, StatusCode::CREATED);
    assert_eq!(
        enabled_for(&app, Some(&bob)).await,
        json!(["orders:Reorder"])
    );
    assert_eq!(enabled_for(&app, None).await, json!([]));
}

#[tokio::test]
async fn only_callers_a_policy_allows_see_or_change_rollouts() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;

    let user_lists = app.get_as(&ada, "/api/v1/features").await;
    assert_eq!(user_lists.status, StatusCode::FORBIDDEN);
    assert_eq!(user_lists.body["code"], "authorization.denied");
    let user_sets = app
        .put_json_as(&ada, REORDER, json!({ "everyone": true }))
        .await;
    assert_eq!(user_sets.status, StatusCode::FORBIDDEN);
    let anonymous = app.get("/api/v1/features").await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

    // Support staff see every rollout, through FeaturesReadOnlyAccess, and
    // change none.
    assert_eq!(
        app.get_as(&support, "/api/v1/features").await.status,
        StatusCode::OK
    );
    let support_sets = app
        .put_json_as(&support, REORDER, json!({ "everyone": true }))
        .await;
    assert_eq!(support_sets.status, StatusCode::FORBIDDEN);
    assert_eq!(enabled_for(&app, Some(&ada)).await, json!([]));
}

#[tokio::test]
async fn unknown_features_and_impossible_rollouts_are_refused() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;

    let unknown = app
        .put_json_as(
            &admin,
            "/api/v1/features/orders:Refunds",
            json!({ "everyone": true }),
        )
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND, "{unknown:?}");
    assert_eq!(unknown.body["code"], "features.unknown_feature");

    let percent = app
        .put_json_as(&admin, REORDER, json!({ "percent": 101 }))
        .await;
    assert_eq!(percent.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(percent.body["code"], "features.invalid_percent");

    let users: Vec<String> = (0..1_001)
        .map(|n| format!("00000000-0000-0000-0000-{n:012}"))
        .collect();
    let crowd = app
        .put_json_as(&admin, REORDER, json!({ "users": users }))
        .await;
    assert_eq!(crowd.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(crowd.body["code"], "features.too_many_users");

    // A misspelt field would otherwise leave the feature off without a word.
    let misspelt = app
        .put_json_as(&admin, REORDER, json!({ "everybody": true }))
        .await;
    assert_eq!(misspelt.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(misspelt.body["code"], "request.invalid_body");

    let listed = app.get_as(&admin, "/api/v1/features").await;
    assert_eq!(listed.body[0]["updatedAt"], Value::Null, "nothing was set");
}

#[tokio::test]
async fn graphql_sees_and_sets_rollouts_too() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let order = place_order(&app, &ada).await;
    let reorder = "mutation($id: UUID!) { reorder(id: $id) { totalCents customerId } }";

    let off = app.graphql_as(&ada, reorder, json!({ "id": order })).await;
    assert_eq!(off["errors"][0]["extensions"]["code"], "NOT_FOUND", "{off}");
    assert_eq!(
        off["errors"][0]["extensions"]["reason"],
        "feature.unavailable"
    );

    let set = app
        .graphql_as(
            &admin,
            "mutation($users: [UUID!]!) { updateFeature(name: \"orders:Reorder\", \
             rollout: { users: $users }) { name rollout { everyone percent users } updatedBy } }",
            json!({ "users": [ada.id] }),
        )
        .await;
    assert_eq!(set["errors"], Value::Null, "{set}");
    assert_eq!(
        set["data"]["updateFeature"],
        json!({
            "name": "orders:Reorder",
            "rollout": { "everyone": false, "percent": 0, "users": [ada.id] },
            "updatedBy": admin.id,
        })
    );

    let again = app.graphql_as(&ada, reorder, json!({ "id": order })).await;
    assert_eq!(again["errors"], Value::Null, "{again}");
    assert_eq!(again["data"]["reorder"]["totalCents"], 1_250);
    let enabled = "{ enabledFeatures }";
    assert_eq!(
        app.graphql_as(&ada, enabled, json!({})).await["data"]["enabledFeatures"],
        json!(["orders:Reorder"])
    );
    assert_eq!(
        app.graphql_as(&bob, enabled, json!({})).await["data"]["enabledFeatures"],
        json!([])
    );
    let listed = app
        .graphql_as(&admin, "{ features { name rollout { users } } }", json!({}))
        .await;
    assert_eq!(
        listed["data"]["features"],
        json!([{ "name": "orders:Reorder", "rollout": { "users": [ada.id] } }])
    );
}
