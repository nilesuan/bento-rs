use serde_json::json;
use uuid::Uuid;

use crate::support::{TestApp, register_user};

#[tokio::test]
async fn registers_a_user_and_places_an_order() {
    let app = TestApp::in_memory();

    let registered = app
        .graphql(
            "mutation($input: RegisterUserInput!) { registerUser(input: $input) { id email } }",
            json!({ "input": { "email": "ada@example.com", "name": "Ada Lovelace" } }),
        )
        .await;
    assert!(registered.get("errors").is_none(), "{registered}");
    let user_id = registered["data"]["registerUser"]["id"]
        .as_str()
        .expect("an id")
        .to_owned();

    let placed = app
        .graphql(
            "mutation($input: PlaceOrderInput!) { placeOrder(input: $input) { id status totalCents } }",
            json!({ "input": { "customerId": user_id, "totalCents": 1500 } }),
        )
        .await;
    assert!(placed.get("errors").is_none(), "{placed}");
    assert_eq!(placed["data"]["placeOrder"]["status"], "PLACED");

    let read = app
        .graphql(
            "query($id: UUID!) { user(id: $id) { email } orders(customerId: $id) { totalCents } }",
            json!({ "id": user_id }),
        )
        .await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(read["data"]["user"]["email"], "ada@example.com");
    assert_eq!(read["data"]["orders"][0]["totalCents"], 1500);
}

#[tokio::test]
async fn errors_carry_code_and_reason_extensions() {
    let app = TestApp::in_memory();
    register_user(&app, "ada@example.com").await;

    let response = app
        .graphql(
            "mutation { registerUser(input: { email: \"ada@example.com\", name: \"Ada\" }) { id } }",
            json!({}),
        )
        .await;

    let error = &response["errors"][0];
    assert_eq!(error["extensions"]["code"], "CONFLICT", "{response}");
    assert_eq!(error["extensions"]["reason"], "users.email_taken");
}

#[tokio::test]
async fn a_missing_user_is_null_not_an_error() {
    let app = TestApp::in_memory();

    let response = app
        .graphql(
            "query($id: UUID!) { user(id: $id) { id } }",
            json!({ "id": Uuid::now_v7() }),
        )
        .await;

    assert!(response.get("errors").is_none(), "{response}");
    assert!(response["data"]["user"].is_null());
}
