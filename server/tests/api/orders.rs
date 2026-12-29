//! Orders, the example, over REST and GraphQL: customers place, list, cancel
//! and repeat their own, a policy decides who sees or cancels someone else's,
//! and a deleted customer's are erased.

use std::{collections::BTreeSet, sync::Arc};

use axum::http::StatusCode;
use kernel::{Clock, SystemClock, TimeDelta, Timestamp};
use orders_domain::{CustomerId, Order, OrderId, OrderRepository, OrderStatus};
use orders_infrastructure::InMemoryOrderRepository;
use serde_json::{Value, json};
use server::Orders;
use testing::{PASSWORD, TestUser, openapi};

use crate::support::TestApp;

/// Places an order as `customer`, and returns its id.
async fn place(app: &TestApp, customer: &TestUser, total_cents: i64) -> String {
    let order = json!({ "totalCents": total_cents });
    let placed = app.post_as(customer, "/api/v1/orders", order).await;
    assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
    placed.body["id"].as_str().expect("an id").to_owned()
}

/// The program, with the memory that it keeps orders in, where [`store`]
/// puts one that no request can place.
async fn app_and_orders() -> (testing::TestApp, Arc<InMemoryOrderRepository>) {
    let orders = Arc::new(InMemoryOrderRepository::default());
    let program = server::program_with(Orders {
        in_memory: orders.clone(),
    });
    (testing::TestApp::of(&program).await, orders)
}

/// Stores an order of `customer`'s, whatever its total, as one placed before
/// totals had a limit, and returns its id.
async fn store(orders: &InMemoryOrderRepository, customer: &TestUser, total_cents: i64) -> String {
    let id = OrderId::generate();
    let order = Order::restore(
        id,
        CustomerId::from_uuid(customer.uuid()),
        total_cents,
        OrderStatus::Placed,
        SystemClock.now(),
        None,
    );
    orders.insert(&order).await.expect("stored");
    id.to_string()
}

#[tokio::test]
async fn customers_place_list_and_cancel_their_orders() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
    assert_eq!(placed.body["status"], "PLACED");
    assert_eq!(placed.body["totalCents"], 4200);
    assert_eq!(placed.body["customerId"], ada.id.as_str());
    let id = placed.body["id"].as_str().expect("an id");

    let listed = app.get_as(&ada, "/api/v1/orders").await;
    assert_eq!(listed.status, StatusCode::OK);
    assert_eq!(listed.body["items"].as_array().map(Vec::len), Some(1));

    // A field or filter the routes do not know is refused, never ignored.
    let stale = app
        .post_as(
            &ada,
            "/api/v1/orders",
            json!({ "customerId": ada.id.as_str(), "totalCents": 4200 }),
        )
        .await;
    assert_eq!(stale.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(stale.body["code"], "request.invalid_body");
    let misspelt = app
        .get_as(&ada, &format!("/api/v1/orders?customer_id={}", ada.id))
        .await;
    assert_eq!(misspelt.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(misspelt.body["code"], "request.invalid_query");

    let cancel = format!("/api/v1/orders/{id}/cancel");
    let cancelled = app.post_empty_as(&ada, &cancel).await;
    assert_eq!(cancelled.status, StatusCode::OK);
    assert_eq!(cancelled.body["status"], "CANCELLED");
    assert!(cancelled.body["cancelledAt"].is_string());

    let again = app.post_empty_as(&ada, &cancel).await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.body["code"], "orders.already_cancelled");
}

/// `orders:Reorder` is off until an admin turns it on, and while it is, the
/// route does not exist for the caller.
#[tokio::test]
async fn customers_place_an_order_again_once_its_feature_is_on() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let order = place(&app, &ada, 4200).await;
    let reorder = format!("/api/v1/orders/{order}/reorder");

    let off = app.post_empty_as(&ada, &reorder).await;
    assert_eq!(off.status, StatusCode::NOT_FOUND, "{off:?}");
    assert_eq!(off.body["code"], "feature.unavailable");

    app.turn_on("orders:Reorder").await;
    let on = app.post_empty_as(&ada, &reorder).await;
    assert_eq!(on.status, StatusCode::CREATED, "{on:?}");
    assert_eq!(on.body["totalCents"], 4200);
    assert_ne!(on.body["id"], order);
}

#[tokio::test]
async fn orders_are_private_to_their_customer() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    let id = placed.body["id"].as_str().expect("an id");

    let read = app.get_as(&bob, &format!("/api/v1/orders/{id}")).await;
    assert_eq!(read.status, StatusCode::NOT_FOUND);
    assert_eq!(read.body["code"], "orders.not_found");

    let cancel = app
        .post_empty_as(&bob, &format!("/api/v1/orders/{id}/cancel"))
        .await;
    assert_eq!(cancel.status, StatusCode::NOT_FOUND);

    let list = app
        .get_as(&bob, &format!("/api/v1/orders?customerId={}", ada.id))
        .await;
    assert_eq!(list.status, StatusCode::FORBIDDEN);
    assert_eq!(list.body["code"], "authorization.denied");

    let anonymous = app
        .post("/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(anonymous.body["code"], "authentication.required");
}

#[tokio::test]
async fn support_staff_read_any_order_but_cannot_cancel_it() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    let placed = app
        .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
        .await;
    let id = placed.body["id"].as_str().expect("an id");

    let read = app.get_as(&support, &format!("/api/v1/orders/{id}")).await;
    assert_eq!(read.status, StatusCode::OK);
    let list = app
        .get_as(&support, &format!("/api/v1/orders?customerId={}", ada.id))
        .await;
    assert_eq!(list.body["items"].as_array().map(Vec::len), Some(1));

    let cancel = app
        .post_empty_as(&support, &format!("/api/v1/orders/{id}/cancel"))
        .await;
    assert_eq!(cancel.status, StatusCode::FORBIDDEN);
    assert_eq!(cancel.body["code"], "authorization.denied");
}

/// A policy that hides an order from a read hides it from the list too:
/// the list refuses any page that holds the order, and names no order. It
/// does so for a deny of reading alone, since the list returns what a read
/// returns (ADR 0071).
#[tokio::test]
async fn an_order_hidden_from_support_refuses_every_list_that_holds_it() {
    let orders = "query($id: UUID!) { orders(customerId: $id) { nodes { totalCents } } }";
    for actions in [
        json!(["orders:GetOrder", "orders:ListOrders"]),
        json!("orders:GetOrder"),
    ] {
        let app = TestApp::in_memory().await;
        let ada = app.sign_up("ada@example.com").await;
        let admin = app.admin("admin@example.com").await;
        let support = app.user_with_role("support@example.com", "support").await;
        app.grant(
            &admin,
            "support",
            "NoLargeOrders",
            json!({ "Statement": {
                "Effect": "Deny",
                "Action": actions,
                "Resource": "urn:bento::orders:order/*",
                "Condition": { "NumericGreaterThan": { "orders:TotalCents": 100_000 } }
            } }),
        )
        .await;
        let list = format!("/api/v1/orders?customerId={}", ada.id);
        app.post_as(&ada, "/api/v1/orders", json!({ "totalCents": 4200 }))
            .await;
        let small = app.get_as(&support, &list).await;
        assert_eq!(small.status, StatusCode::OK, "{actions}: {small:?}");
        assert_eq!(small.body["items"].as_array().map(Vec::len), Some(1));

        let placed = app
            .post_as(&ada, "/api/v1/orders", json!({ "totalCents": 250_000 }))
            .await;
        let id = placed.body["id"].as_str().expect("an id");

        let read = app.get_as(&support, &format!("/api/v1/orders/{id}")).await;
        assert_eq!(read.status, StatusCode::NOT_FOUND, "{actions}: {read:?}");
        let refused = app.get_as(&support, &list).await;
        assert_eq!(
            refused.status,
            StatusCode::FORBIDDEN,
            "{actions}: {refused:?}"
        );
        assert_eq!(refused.body["code"], "authorization.denied");
        let detail = refused.body["detail"].as_str().expect("a detail");
        assert!(!detail.contains(id), "it names no order: {detail}");
        let refused = app
            .graphql_as(&support, orders, json!({ "id": ada.id }))
            .await;
        let error = &refused["errors"][0];
        assert_eq!(error["extensions"]["code"], "FORBIDDEN", "{refused}");
        assert_eq!(error["extensions"]["reason"], "authorization.denied");
        let message = error["message"].as_str().expect("a message");
        assert!(!message.contains(id), "it names no order: {message}");
        let own = app.get_as(&ada, "/api/v1/orders").await;
        assert_eq!(
            own.body["items"].as_array().map(Vec::len),
            Some(2),
            "the customer still lists both: {own:?}"
        );
    }
}

#[tokio::test]
async fn a_deleted_customers_orders_are_erased() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let order = format!("/api/v1/orders/{}", place(&app, &ada, 4200).await);
    let before = app.get_as(&admin, &order).await;
    assert_eq!(before.status, StatusCode::OK, "{before:?}");

    let user = format!("/api/v1/users/{}", ada.id);
    let deleted = app.delete_as(&admin, &user).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
    app.run_jobs().await;

    let after = app.get_as(&admin, &order).await;
    assert_eq!(after.status, StatusCode::NOT_FOUND, "{after:?}");
}

#[tokio::test]
async fn an_order_total_is_at_most_what_graphql_can_send() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let largest = app
        .post_as(
            &ada,
            "/api/v1/orders",
            json!({ "totalCents": 2_147_483_647_i64 }),
        )
        .await;
    let over = app
        .post_as(
            &ada,
            "/api/v1/orders",
            json!({ "totalCents": 2_147_483_648_i64 }),
        )
        .await;

    assert_eq!(largest.status, StatusCode::CREATED, "{largest:?}");
    assert_eq!(largest.body["totalCents"], 2_147_483_647_i64);
    assert_eq!(over.status, StatusCode::UNPROCESSABLE_ENTITY, "{over:?}");
    assert_eq!(over.body["code"], "orders.total_too_large");
}

#[tokio::test]
async fn signs_up_places_an_order_and_reads_it_back() {
    let app = TestApp::in_memory().await;

    let signed_up = app
        .graphql(
            "mutation($input: SignUpInput!) {
                signUp(input: $input) { accessToken refreshToken tokenType userId emailVerified }
            }",
            json!({ "input": { "email": "ada@example.com", "name": "Ada Lovelace", "password": PASSWORD } }),
        )
        .await;
    assert!(signed_up.get("errors").is_none(), "{signed_up}");
    let session = &signed_up["data"]["signUp"];
    assert_eq!(session["tokenType"], "Bearer");
    assert_eq!(session["emailVerified"], false);
    let ada = TestUser {
        id: session["userId"].as_str().expect("an id").to_owned(),
        email: "ada@example.com".to_owned(),
        access_token: session["accessToken"].as_str().expect("a token").to_owned(),
        refresh_token: session["refreshToken"]
            .as_str()
            .expect("a token")
            .to_owned(),
    };

    let placed = app
        .graphql_as(
            &ada,
            "mutation { placeOrder(input: { totalCents: 1500 }) { id status customerId } }",
            json!({}),
        )
        .await;
    assert!(placed.get("errors").is_none(), "{placed}");
    assert_eq!(placed["data"]["placeOrder"]["status"], "PLACED");
    assert_eq!(placed["data"]["placeOrder"]["customerId"], ada.id.as_str());

    let read = app
        .graphql_as(
            &ada,
            "{ me { email } orders { nodes { totalCents } } }",
            json!({}),
        )
        .await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(read["data"]["me"]["email"], "ada@example.com");
    assert_eq!(read["data"]["orders"]["nodes"][0]["totalCents"], 1500);
}

#[tokio::test]
async fn an_order_total_graphqls_int_cannot_hold_is_refused() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let place =
        "mutation($total: Int!) { placeOrder(input: { totalCents: $total }) { totalCents } }";

    let largest = app
        .graphql_as(&ada, place, json!({ "total": 2_147_483_647_i64 }))
        .await;
    let over = app
        .graphql_response_as(&ada, place, json!({ "total": 2_147_483_648_i64 }))
        .await;

    assert!(largest.get("errors").is_none(), "{largest}");
    assert_eq!(
        largest["data"]["placeOrder"]["totalCents"],
        2_147_483_647_i64
    );
    assert_eq!(
        over.status,
        StatusCode::OK,
        "GraphQL's errors come in a 200"
    );
    let error = &over.body["errors"][0];
    assert_eq!(
        error["extensions"]["code"], "BAD_USER_INPUT",
        "{:?}",
        over.body
    );
    assert_eq!(error["extensions"]["reason"], "orders.total_too_large");
}

#[tokio::test]
async fn order_lookup_refuses_a_legacy_total_graphqls_int_cannot_hold() {
    let (app, orders) = app_and_orders().await;
    let customer = app.sign_up("legacy@example.com").await;
    let valid = store(&orders, &customer, i64::from(i32::MAX)).await;
    let invalid = store(&orders, &customer, i64::from(i32::MAX) + 1).await;
    let lookup = "query($id: UUID!) { order(id: $id) { id totalCents } }";

    let valid_order = app
        .graphql_as(&customer, lookup, json!({ "id": valid }))
        .await;
    assert!(valid_order.get("errors").is_none(), "{valid_order}");
    assert_eq!(valid_order["data"]["order"]["id"], valid);
    assert_eq!(valid_order["data"]["order"]["totalCents"], i32::MAX);

    let invalid_order = app
        .graphql_as(&customer, lookup, json!({ "id": invalid }))
        .await;
    assert_eq!(invalid_order["data"], json!({ "order": null }));
    let errors = invalid_order["errors"].as_array().expect("field error");
    assert_eq!(errors.len(), 1, "{invalid_order}");
    assert_eq!(errors[0]["path"], json!(["order", "totalCents"]));
    assert_eq!(errors[0]["extensions"]["code"], "INTERNAL_SERVER_ERROR");

    let metadata = app.graphql_as(
        &customer,
        "query($id: UUID!) { order(id: $id) { id ...Total @skip(if: true) } } fragment Total on Order { totalCents }",
        json!({ "id": invalid }),
    ).await;
    assert!(metadata.get("errors").is_none(), "{metadata}");
    assert_eq!(metadata["data"]["order"]["id"], invalid);

    let mutation = "mutation($id: UUID!) { cancelOrder(id: $id) { id totalCents } }";
    let cancelled = app
        .graphql_as(&customer, mutation, json!({ "id": invalid }))
        .await;
    assert_eq!(cancelled["data"], json!({ "cancelOrder": null }));
    assert_eq!(
        cancelled["errors"][0]["path"],
        json!(["cancelOrder", "totalCents"])
    );

    let retry = app
        .graphql_as(&customer, mutation, json!({ "id": invalid }))
        .await;
    assert_eq!(
        retry["errors"][0]["extensions"]["reason"],
        "orders.already_cancelled"
    );
    assert_eq!(
        retry["data"],
        Value::Null,
        "left out, as any failed field: {retry}"
    );

    // Not asked for its total, the cancel answers the order.
    let other = store(&orders, &customer, i64::from(i32::MAX) + 1).await;
    let without_total = app
        .graphql_as(
            &customer,
            "mutation($id: UUID!) { cancelOrder(id: $id) { id status } }",
            json!({ "id": other }),
        )
        .await;
    assert!(without_total.get("errors").is_none(), "{without_total}");
    assert_eq!(
        without_total["data"]["cancelOrder"],
        json!({ "id": other, "status": "CANCELLED" })
    );
}

#[tokio::test]
async fn legacy_total_nulls_repeated_selections_at_only_the_failed_path() {
    let (app, orders) = app_and_orders().await;
    let customer = app.sign_up("repeated@example.com").await;
    let id = store(&orders, &customer, i64::from(i32::MAX) + 1).await;
    let response = app
        .graphql_as(
            &customer,
            "query($id: UUID!) {
                order(id: $id) { id }
                ...Total
                metadata: order(id: $id) { id totalCents @skip(if: true) }
                orders {
                    edges { cursor node { id } node { totalCents } }
                    nodes { id }
                    nodes { cents: totalCents }
                    metadata: nodes { id }
                }
            }
            fragment Total on Query { order(id: $id) { cents: totalCents } }",
            json!({ "id": id }),
        )
        .await;

    let data = &response["data"];
    assert_eq!(data["order"], json!(null), "{response}");
    assert_eq!(data["metadata"]["id"], id);
    assert_eq!(data["orders"]["edges"][0]["node"], json!(null));
    assert!(data["orders"]["edges"][0]["cursor"].is_string());
    assert_eq!(data["orders"]["nodes"], json!([null]));
    assert_eq!(data["orders"]["metadata"][0]["id"], id);

    let errors = response["errors"].as_array().expect("field errors");
    assert_eq!(errors.len(), 3, "{response}");
    for path in [
        json!(["order", "cents"]),
        json!(["orders", "edges", 0, "node", "totalCents"]),
        json!(["orders", "nodes", 0, "cents"]),
    ] {
        assert!(
            errors.iter().any(|error| error["path"] == path),
            "{response}"
        );
    }
}

/// A time, as REST or GraphQL writes it.
fn time(value: &Value) -> Timestamp {
    let text = value.as_str().expect("a time");
    text.parse().expect("an RFC 3339 time")
}

#[tokio::test]
async fn the_one_list_says_who_cancelled_another_users_order_over_rest() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    let ada = app.sign_up("ada@example.com").await;
    let hers = place(&app, &ada, 4200).await;
    let own = place(&app, &ada, 4200).await;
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
    let record = &about_ada.body["items"][0];
    assert_eq!(
        about_ada.body["items"],
        json!([{
            "id": record["id"],
            "changedAt": record["changedAt"],
            "actorKind": "USER",
            "actorId": admin.id,
            "action": "orders:CancelOrder",
            "resource": order,
            "related": null,
            "principalId": ada.id,
        }]),
        "the admin's cancel of her order, once: neither support's refused cancel, nor the \
         one that found it cancelled, nor hers of her own order adds one"
    );
    let at = time(&record["changedAt"]);
    assert_eq!(
        at,
        time(&cancelled.body["cancelledAt"]),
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
    let hers = place(&app, &ada, 4200).await;
    let own = place(&app, &ada, 4200).await;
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
    let at = time(&record["changedAt"]);
    assert_eq!(
        at,
        time(&cancelled["data"]["cancelOrder"]["cancelledAt"]),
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

/// The body of `GET /api/v1/orders/{id}` has the properties of `OrderDto`,
/// `totalCents` included, which GraphQL reads through a resolver, and an
/// order that was never cancelled has a null `cancelledAt`.
#[tokio::test]
async fn an_order_is_the_order_that_the_openapi_document_describes() {
    let document = openapi::document(&server::program()).await;
    let schema = &document["components"]["schemas"]["OrderDto"];
    let get = &document["paths"]["/api/v1/orders/{id}"]["get"];
    assert_eq!(
        openapi::resolve(
            &document,
            &get["responses"]["200"]["content"]["application/json"]["schema"]
        ),
        schema
    );
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let order = place(&app, &ada, 1250).await;

    let response = app.get_as(&ada, &format!("/api/v1/orders/{order}")).await;

    assert_eq!(response.status, StatusCode::OK, "{response:?}");
    let keys: BTreeSet<&str> = response
        .body
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    let properties: BTreeSet<&str> = schema["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, properties);
    assert!(properties.contains("totalCents"));
    let required: Vec<&str> = schema["required"]
        .as_array()
        .expect("required")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(!required.contains(&"cancelledAt"), "{required:?}");
    assert!(required.contains(&"placedAt"), "{required:?}");
}
