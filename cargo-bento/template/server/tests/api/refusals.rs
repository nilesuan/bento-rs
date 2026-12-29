//! What each route and field of this program's modules asks its `Authorizer`
//! for, and that each refuses a caller whom no policy allows it, and changes
//! nothing.
//!
//! [`ASKS`] has a row for each action that a route and its field ask for. The
//! tests send each row's requests as someone who may do everything but what
//! it says, who is refused, and as someone who may do that and no more, who
//! is let through. An action, a route or a field that is left out fails.
//!
//! `cargo xtask new-module` and `cargo xtask new-use-case` write the rows of
//! what they make. Those of Bento's own modules are in Bento's tests.

// Whatever a row may say, whether this program's rows say it yet or not.
use testing::refusals::*;

use crate::support::TestApp;

/// All that this file says of the program.
const TABLE: Table = Table {
    asks: ASKS,
    no_request_asks: NO_REQUEST_ASKS,
    ask_for_nothing: ASK_FOR_NOTHING,
    setup: SETUP,
    state: STATE,
};

/// What every route and field asks, a row for each action: the action, the
/// resource after `urn:bento::`, how it refuses, the REST request, and the
/// GraphQL operation that does the same (`rest_only` where none does).
///
/// It refuses with `Denied`, a 403, where the use case asks `authorize`;
/// `Hidden`, a 404 with that code, where it asks `authorize_or_hide`; and
/// `HiddenUnlessReadable` where it asks `authorize_or_hide_unless_readable`.
/// `<owner>` stands for the user who has what the rows name, and `<order>`
/// and the like for the ids that [`world`] gives.
const ASKS: &[Ask] = &[
    // Each module's rows, under its name.
    // example:start
    // orders
    ask(
        "orders:PlaceOrder",
        "orders:order/*",
        Denied,
        "POST /api/v1/orders",
        "mutation { placeOrder(input: { totalCents: 100 }) { id } }",
    )
    .with_body(r#"{ "totalCents": 100 }"#)
    .allowed_to_all_by("OrdersSelfService"),
    ask(
        "orders:GetOrder",
        "orders:order/<order>",
        Hidden("orders.not_found"),
        "GET /api/v1/orders/<order>",
        r#"{ order(id: "<order>") { status } }"#,
    ),
    ask(
        "orders:ListOrders",
        "orders:order/*",
        Denied,
        "GET /api/v1/orders?customerId=<owner>",
        r#"{ orders(customerId: "<owner>") { nodes { id } } }"#,
    ),
    ask(
        "orders:GetOrder",
        "orders:order/*",
        Denied,
        "GET /api/v1/orders?customerId=<owner>",
        r#"{ orders(customerId: "<owner>") { nodes { id } } }"#,
    ),
    ask(
        "orders:CancelOrder",
        "orders:order/<order>",
        HiddenUnlessReadable("orders.not_found"),
        "POST /api/v1/orders/<order>/cancel",
        r#"mutation { cancelOrder(id: "<order>") { status } }"#,
    ),
    ask(
        "orders:GetOrder",
        "orders:order/<order>",
        Hidden("orders.not_found"),
        "POST /api/v1/orders/<order>/reorder",
        r#"mutation { reorder(id: "<order>") { id } }"#,
    ),
    ask(
        "orders:PlaceOrder",
        "orders:order/*",
        HiddenUnlessReadable("orders.not_found"),
        "POST /api/v1/orders/<order>/reorder",
        r#"mutation { reorder(id: "<order>") { id } }"#,
    )
    .allowed_to_all_by("OrdersSelfService"),
    // example:end
];

/// The actions that no request asks for, each with the reason: such as one
/// that only the system or a bridge asks for.
const NO_REQUEST_ASKS: &[(&str, &str)] = &[];

/// The routes that ask for no action, each with its GraphQL field, if it has
/// one, and the reason: such as a webhook, whose signature says who sent it.
const ASK_FOR_NOTHING: &[(&str, Option<&str>, &str)] = &[];

/// What an admin sends before each request, with its body: what the rows need
/// besides what [`world`] makes.
const SETUP: &[(&str, Option<&str>)] = &[
    // Such as a feature turned on for everyone: `PUT /api/v1/features/<name>`,
    // with `{ "everyone": true }`.
    // example:start
    (
        "PUT /api/v1/features/orders:Reorder",
        Some(r#"{ "everyone": true }"#),
    ),
    // example:end
];

/// What an admin reads before and after the requests, to see what they
/// changed. The tests see for themselves who is still signed in, and which
/// jobs, emails and files there are.
const STATE: &[&str] = &[
    // Who changed what of someone else's.
    "/api/v1/audit/changes?limit=100",
    // example:start
    "/api/v1/orders?customerId=<owner>",
    "/api/v1/orders?customerId=<plain>",
    "/api/v1/orders?customerId=<broad>",
    "/api/v1/orders?customerId=<allowed>",
    // example:end
];

/// What each request finds: an app of its own, where `owner` has one of
/// everything that the rows name.
async fn world() -> World {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let owner = app.sign_up("owner@example.com").await;

    let ids = vec![
        // What stands for an id in the rows, and the request that made it.
        // example:start
        (
            "<order>",
            id(app
                .post_as(&owner, "/api/v1/orders", json!({ "totalCents": 1250 }))
                .await),
        ),
        // example:end
    ];
    World::new(app, admin, owner, ids)
}

#[tokio::test(flavor = "multi_thread")]
async fn each_action_refuses_a_caller_whom_no_policy_allows_it() {
    TABLE.check_requests(world).await;
}

#[test]
fn every_action_has_a_request_that_is_refused() {
    TABLE.check_actions(&server::program());
}

/// Two routes can ask for one action, and either can ask for it wrongly, so
/// each has a row, not only each action.
#[tokio::test]
async fn every_route_and_field_has_a_row() {
    TABLE.check_routes_and_fields(&server::program()).await;
}
