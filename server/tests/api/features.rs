//! Feature flags over REST and GraphQL: every feature is off until an admin
//! turns it on, for everyone, some users or a share of them, and a feature
//! that is off does not exist for the caller. `orders:Reorder` is the
//! example. Some features stay, and some are on for everyone or for no one:
//! `files:SweepUnusedContent` is both (ADR 0171).

use std::time::Duration;

use axum::http::StatusCode;
use framework::SetRollout;
use kernel::{AppError, TimeDelta};
use serde_json::{Value, json};

use crate::support::{TestApp, TestResponse, TestUser};

const REORDER: &str = "/api/v1/features/orders:Reorder";
const SWEEP: &str = "/api/v1/features/files:SweepUnusedContent";

/// `orders:Reorder` as `admin` lists it.
async fn listed_reorder(app: &TestApp, admin: &TestUser) -> Value {
    let listed = app.get_as(admin, "/api/v1/features").await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    reorder_in(&listed.body)
}

/// `orders:Reorder` in a list that holds every module's features.
fn reorder_in(features: &Value) -> Value {
    features
        .as_array()
        .expect("a list")
        .iter()
        .find(|feature| feature["name"] == "orders:Reorder")
        .expect("orders:Reorder is listed")
        .clone()
}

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
    let listed = listed_reorder(&app, &admin).await;
    assert!(listed["description"].is_string());
    assert_eq!(
        listed["rollout"],
        json!({ "everyone": false, "percent": 0, "users": [] })
    );
    assert_eq!(listed["updatedAt"], Value::Null);
    assert_eq!(listed["version"], Value::Null, "never set");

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

    let listed = listed_reorder(&app, &admin).await;
    assert_eq!(listed["updatedAt"], Value::Null, "nothing was set");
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
        reorder_in(&listed["data"]["features"]),
        json!({ "name": "orders:Reorder", "rollout": { "users": [ada.id] } })
    );
}

/// Two admins edit what they read of one rollout: the second save would
/// undo the first unseen. With the version it read, it is refused, and
/// nothing changes (ADR 0083).
#[tokio::test]
async fn a_change_made_from_a_stale_read_is_refused_and_changes_nothing() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let first = app
        .put_json_as(&admin, REORDER, json!({ "users": [ada.id] }))
        .await;
    assert_eq!(first.status, StatusCode::OK, "{first:?}");
    let read = first.body["version"].clone();
    assert!(read.is_string(), "{first:?}");
    assert_eq!(
        listed_reorder(&app, &admin).await["version"],
        read,
        "the list gives the version the change answered"
    );

    // Sent back unchanged, it saves.
    app.advance(TimeDelta::seconds(1));
    let saved = app
        .put_json_as(
            &admin,
            REORDER,
            json!({ "users": [ada.id, bob.id], "expectedVersion": read }),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{saved:?}");
    assert_eq!(
        saved.body["rollout"]["users"].as_array().map(Vec::len),
        Some(2)
    );
    let current = saved.body["version"].clone();
    assert!(current.is_string(), "{saved:?}");
    assert_ne!(current, read, "each change has a version of its own");

    // Another admin saves an edit of the first read: it would undo that.
    app.advance(TimeDelta::seconds(1));
    let stale = app
        .put_json_as(
            &admin,
            REORDER,
            json!({ "everyone": true, "expectedVersion": read }),
        )
        .await;
    assert_eq!(stale.status, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.body["code"], "features.changed_concurrently");
    let listed = listed_reorder(&app, &admin).await;
    assert_eq!(listed["rollout"], saved.body["rollout"], "nothing changed");
    assert_eq!(listed["version"], current);

    // What no answer gave is not a version, the time it was set included.
    let updated_at = listed["updatedAt"].clone();
    for malformed in [json!(""), json!("yesterday"), updated_at] {
        let refused = app
            .put_json_as(
                &admin,
                REORDER,
                json!({ "everyone": true, "expectedVersion": malformed }),
            )
            .await;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{malformed}: {refused:?}"
        );
        assert_eq!(refused.body["code"], "features.invalid_version");
    }
    assert_eq!(listed_reorder(&app, &admin).await["version"], current);

    // Without one, a change replaces whatever is stored, as before.
    let blind = app
        .put_json_as(&admin, REORDER, json!({ "everyone": true }))
        .await;
    assert_eq!(blind.status, StatusCode::OK, "{blind:?}");
    assert_eq!(blind.body["rollout"]["everyone"], true);
}

/// Erasing a deleted user takes them out of every rollout (ADR 0042). An
/// admin's save of what they read before would name them again, for good;
/// with the version it read, it is refused.
#[tokio::test]
async fn a_change_read_before_an_erasure_does_not_name_the_user_again() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let set = app
        .put_json_as(&admin, REORDER, json!({ "users": [ada.id, bob.id] }))
        .await;
    assert_eq!(set.status, StatusCode::OK, "{set:?}");
    let read = set.body["version"].clone();
    app.advance(TimeDelta::seconds(1));
    let deleted = app
        .delete_as(&admin, &format!("/api/v1/users/{}", ada.id))
        .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    assert_eq!(app.run_jobs().await, 1, "the erasure's first pass");

    let stale = app
        .put_json_as(
            &admin,
            REORDER,
            json!({ "users": [ada.id, bob.id], "expectedVersion": read }),
        )
        .await;

    assert_eq!(stale.status, StatusCode::CONFLICT, "{stale:?}");
    assert_eq!(stale.body["code"], "features.changed_concurrently");
    let listed = listed_reorder(&app, &admin).await;
    assert_eq!(listed["rollout"]["users"], json!([bob.id]));
    assert!(listed["version"].is_string(), "{listed}");
    assert_ne!(listed["version"], read, "erasing her set the rollout again");
}

#[tokio::test]
async fn graphql_refuses_a_change_made_from_a_stale_read_too() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let update = "mutation($rollout: RolloutInput!) { updateFeature(name: \"orders:Reorder\", \
                  rollout: $rollout) { rollout { everyone users } version } }";
    let set = app
        .graphql_as(&admin, update, json!({ "rollout": { "users": [ada.id] } }))
        .await;
    assert_eq!(set["errors"], Value::Null, "{set}");
    let read = set["data"]["updateFeature"]["version"].clone();
    assert!(read.is_string(), "{set}");
    let listed = app
        .graphql_as(&admin, "{ features { name version } }", json!({}))
        .await;
    assert_eq!(
        reorder_in(&listed["data"]["features"]),
        json!({ "name": "orders:Reorder", "version": read })
    );

    app.advance(TimeDelta::seconds(1));
    let saved = app
        .graphql_as(
            &admin,
            update,
            json!({ "rollout": { "everyone": true, "expectedVersion": read } }),
        )
        .await;
    assert_eq!(saved["errors"], Value::Null, "{saved}");
    let current = saved["data"]["updateFeature"]["version"].clone();
    assert_ne!(current, read, "{saved}");

    let stale = app
        .graphql_as(
            &admin,
            update,
            json!({ "rollout": { "users": [ada.id], "expectedVersion": read } }),
        )
        .await;
    assert_eq!(stale["data"], Value::Null, "{stale}");
    assert_eq!(
        stale["errors"][0]["extensions"]["code"], "CONFLICT",
        "{stale}"
    );
    assert_eq!(
        stale["errors"][0]["extensions"]["reason"],
        "features.changed_concurrently"
    );
    let malformed = app
        .graphql_as(
            &admin,
            update,
            json!({ "rollout": { "everyone": true, "expectedVersion": "yesterday" } }),
        )
        .await;
    assert_eq!(
        malformed["errors"][0]["extensions"]["code"], "BAD_USER_INPUT",
        "{malformed}"
    );
    assert_eq!(
        malformed["errors"][0]["extensions"]["reason"],
        "features.invalid_version"
    );

    let listed = app
        .graphql_as(
            &admin,
            "{ features { name rollout { everyone users } version } }",
            json!({}),
        )
        .await;
    assert_eq!(
        reorder_in(&listed["data"]["features"]),
        json!({
            "name": "orders:Reorder",
            "rollout": { "everyone": true, "users": [] },
            "version": current,
        }),
        "nothing changed"
    );
}

/// What `bento set-rollout <feature> <rollout>` prints, on `app`'s modules,
/// for the feature at `uri`.
async fn set_rollout_command(app: &TestApp, uri: &str, rollout: Value) -> Result<Value, AppError> {
    let (_, feature) = uri.rsplit_once('/').expect("a feature's path");
    let args = [feature.to_owned(), rollout.to_string()];
    let printed = SetRollout::from_args("bento", args)
        .expect("a call that it knows")
        .run(&app.modules().features, Duration::from_secs(30))
        .await?;
    Ok(serde_json::from_str(&printed).expect("it prints JSON"))
}

#[tokio::test]
async fn a_rollout_set_from_the_command_line_applies_from_the_next_request() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let order = place_order(&app, &ada).await;
    let mutation = "mutation($id: UUID!) { reorder(id: $id) { customerId } }";
    let over_graphql = async || app.graphql_as(&ada, mutation, json!({ "id": order })).await;

    let on = set_rollout_command(&app, REORDER, json!({ "percent": 100 }))
        .await
        .expect("on");

    assert_eq!(
        on,
        listed_reorder(&app, &admin).await,
        "as the API lists it"
    );
    assert_eq!(
        reorder(&app, &ada, &order).await.status,
        StatusCode::CREATED
    );
    let again = over_graphql().await;
    assert_eq!(again["data"]["reorder"]["customerId"], ada.id, "{again}");

    app.advance(TimeDelta::seconds(1));
    set_rollout_command(&app, REORDER, json!({}))
        .await
        .expect("off");

    let refused = reorder(&app, &ada, &order).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND, "{refused:?}");
    assert_eq!(refused.body["code"], "feature.unavailable");
    let refused = over_graphql().await;
    assert_eq!(
        refused["errors"][0]["extensions"],
        json!({ "code": "NOT_FOUND", "reason": "feature.unavailable" }),
        "{refused}"
    );

    // Admins see both in the list of changes, as the system's.
    let uri = "/api/v1/audit/changes?resource=urn:bento::features:feature/orders:Reorder";
    let changes = app.get_as(&admin, uri).await;
    assert_eq!(changes.status, StatusCode::OK, "{changes:?}");
    let changes = changes.body["items"].as_array().expect("a page");
    assert_eq!(changes.len(), 2, "{changes:?}");
    for change in changes {
        assert_eq!(change["action"], "features:UpdateFeature");
        assert_eq!(change["actorKind"], "SYSTEM");
        assert_eq!(change["actorId"], Value::Null);
    }
}

/// A script reads the version that a change printed, and names it with its
/// next one: an admin's change in between is not undone (ADR 0083).
#[tokio::test]
async fn the_command_line_undoes_no_change_made_since_the_version_it_names() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let first = set_rollout_command(&app, REORDER, json!({ "percent": 10 }))
        .await
        .expect("the first");
    let wider = json!({ "percent": 50, "expectedVersion": first["version"] });

    app.advance(TimeDelta::seconds(1));
    let off = app.put_json_as(&admin, REORDER, json!({})).await;
    assert_eq!(off.status, StatusCode::OK, "{off:?}");
    let refused = set_rollout_command(&app, REORDER, wider)
        .await
        .expect_err("stale");

    assert_eq!(refused.code(), "features.changed_concurrently");
    assert_eq!(listed_reorder(&app, &admin).await, off.body);
}

#[tokio::test]
async fn the_list_says_which_features_stay_and_which_are_on_for_everyone_or_for_no_one() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;

    let listed = app.get_as(&admin, "/api/v1/features").await;
    let query = "{ features { name lasting allOrNothing } }";
    let over_graphql = app.graphql_as(&admin, query, json!({})).await;

    for list in [&listed.body, &over_graphql["data"]["features"]] {
        let says = |name: &str| {
            let list = list.as_array().expect("a list");
            let feature = list.iter().find(|feature| feature["name"] == name);
            let feature = feature.expect("it is listed");
            ["lasting", "allOrNothing"].map(|says| feature[says].as_bool().expect("yes or no"))
        };
        assert_eq!(says("identity:ConnectedApps"), [true, false]);
        assert_eq!(says("files:SweepUnusedContent"), [true, true]);
        assert_eq!(says("orders:Reorder"), [false, false]);
    }
}

/// The system, which does what such a feature turns on, is in no share of the
/// users: the feature would look on, and nothing would happen.
#[tokio::test]
async fn a_feature_that_is_all_or_nothing_takes_no_rollout_to_some_users() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let on = app
        .put_json_as(&admin, SWEEP, json!({ "everyone": true }))
        .await;
    assert_eq!(on.status, StatusCode::OK, "{on:?}");
    let mutation = "mutation($rollout: RolloutInput!) {
        updateFeature(name: \"files:SweepUnusedContent\", rollout: $rollout) { name }
    }";

    for some in [
        json!({ "percent": 100 }),
        json!({ "users": [admin.id] }),
        json!({ "everyone": true, "percent": 10 }),
    ] {
        let refused = app.put_json_as(&admin, SWEEP, some.clone()).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{some}");
        assert_eq!(refused.body["code"], "features.all_or_nothing");
        let refused = app
            .graphql_as(&admin, mutation, json!({ "rollout": some }))
            .await;
        assert_eq!(
            refused["errors"][0]["extensions"]["reason"], "features.all_or_nothing",
            "{refused}"
        );
        let refused = set_rollout_command(&app, SWEEP, some).await;
        let refused = refused.expect_err("from the command line too");
        assert_eq!(refused.code(), "features.all_or_nothing");
    }

    let listed = app.get_as(&admin, "/api/v1/features").await;
    let listed = listed.body.as_array().expect("a list").clone();
    assert!(listed.contains(&on.body), "nothing changed: {listed:?}");
}
