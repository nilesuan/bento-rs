//! The same use cases over GraphQL.

use serde_json::json;
use uuid::Uuid;

use crate::support::{PASSWORD, TestApp, TestUser};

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
        .graphql_as(&ada, "{ me { email } orders { totalCents } }", json!({}))
        .await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(read["data"]["me"]["email"], "ada@example.com");
    assert_eq!(read["data"]["orders"][0]["totalCents"], 1500);
}

#[tokio::test]
async fn errors_carry_code_and_reason_extensions() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;

    let response = app
        .graphql(
            "mutation($input: SignUpInput!) { signUp(input: $input) { userId } }",
            json!({ "input": { "email": "ada@example.com", "name": "Ada", "password": PASSWORD } }),
        )
        .await;

    let error = &response["errors"][0];
    assert_eq!(error["extensions"]["code"], "CONFLICT", "{response}");
    assert_eq!(error["extensions"]["reason"], "users.email_taken");
}

#[tokio::test]
async fn anonymous_callers_get_no_me_and_no_private_data() {
    let app = TestApp::in_memory().await;

    let me = app.graphql("{ me { id } }", json!({})).await;
    assert!(me.get("errors").is_none(), "{me}");
    assert!(me["data"]["me"].is_null());

    let orders = app.graphql("{ orders { id } }", json!({})).await;
    let error = &orders["errors"][0];
    assert_eq!(error["extensions"]["code"], "UNAUTHENTICATED", "{orders}");
    assert_eq!(error["extensions"]["reason"], "authentication.required");
}

#[tokio::test]
async fn a_missing_user_is_null_not_an_error() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;

    let response = app
        .graphql_as(
            &admin,
            "query($id: UUID!) { user(id: $id) { id } }",
            json!({ "id": Uuid::now_v7() }),
        )
        .await;

    assert!(response.get("errors").is_none(), "{response}");
    assert!(response["data"]["user"].is_null());
}

#[tokio::test]
async fn the_session_flows_work_over_graphql() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    let refreshed = app
        .graphql(
            "mutation($token: String!) { refreshSession(refreshToken: $token) { refreshToken } }",
            json!({ "token": ada.refresh_token }),
        )
        .await;
    assert!(refreshed.get("errors").is_none(), "{refreshed}");
    let next = refreshed["data"]["refreshSession"]["refreshToken"]
        .as_str()
        .expect("a token");

    let token = app.emailed_token("ada@example.com", "verify-email").await;
    let verified = app
        .graphql(
            "mutation($token: String!) { verifyEmail(token: $token) }",
            json!({ "token": token }),
        )
        .await;
    assert_eq!(verified["data"]["verifyEmail"], true, "{verified}");

    let signed_out = app
        .graphql(
            "mutation($token: String!) { signOut(refreshToken: $token) }",
            json!({ "token": next }),
        )
        .await;
    assert_eq!(signed_out["data"]["signOut"], true, "{signed_out}");
    let after = app
        .graphql(
            "mutation($token: String!) { refreshSession(refreshToken: $token) { userId } }",
            json!({ "token": next }),
        )
        .await;
    assert_eq!(
        after["errors"][0]["extensions"]["reason"],
        "identity.invalid_refresh_token"
    );
}
