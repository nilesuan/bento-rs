//! The same use cases over GraphQL.

use axum::http::StatusCode;
use serde_json::{Value, json};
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

/// What README.md and `docs/guides/try-the-api.md` print, for people to paste:
/// change it there too.
#[tokio::test]
async fn the_operations_that_the_docs_print_answer_as_they_say() {
    let app = TestApp::in_memory().await;
    app.sign_up("alice@example.com").await;
    let ada = app.sign_up("ada@example.com").await;

    let signed_in = app
        .graphql(
            "mutation {
                signIn(input: { email: \"alice@example.com\", password: \"correct horse battery staple\" }) {
                    accessToken
                }
            }",
            json!({}),
        )
        .await;
    assert!(signed_in.get("errors").is_none(), "{signed_in}");
    assert!(signed_in["data"]["signIn"]["accessToken"].is_string());

    let place = "mutation { placeOrder(input: { totalCents: 4200 }) { id status } }";
    for _ in 0..2 {
        let placed = app.graphql_as(&ada, place, json!({})).await;
        assert_eq!(placed["data"]["placeOrder"]["status"], "PLACED", "{placed}");
    }
    let asked = app
        .graphql_as(
            &ada,
            "{ me { email name } orders { nodes { totalCents status } } }",
            json!({}),
        )
        .await;
    assert_eq!(
        asked,
        json!({ "data": {
            "me": { "email": "ada@example.com", "name": "Ada Lovelace" },
            "orders": { "nodes": [
                { "totalCents": 4200, "status": "PLACED" },
                { "totalCents": 4200, "status": "PLACED" }
            ] }
        } })
    );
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
    let app = TestApp::in_memory().await;
    let customer = app.sign_up("legacy@example.com").await;
    let valid = app.seed_order(&customer, i64::from(i32::MAX)).await;
    let invalid = app.seed_order(&customer, i64::from(i32::MAX) + 1).await;
    let lookup = "query($id: UUID!) { order(id: $id) { id totalCents } }";

    let valid_order = app
        .graphql_as(&customer, lookup, json!({ "id": valid }))
        .await;
    assert!(valid_order.get("errors").is_none(), "{valid_order}");
    assert_eq!(valid_order["data"]["order"]["id"], valid.to_string());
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
    assert_eq!(metadata["data"]["order"]["id"], invalid.to_string());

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
    let other = app.seed_order(&customer, i64::from(i32::MAX) + 1).await;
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
    let app = TestApp::in_memory().await;
    let customer = app.sign_up("repeated@example.com").await;
    let id = app.seed_order(&customer, i64::from(i32::MAX) + 1).await;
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
    assert_eq!(data["metadata"]["id"], id.to_string());
    assert_eq!(data["orders"]["edges"][0]["node"], json!(null));
    assert!(data["orders"]["edges"][0]["cursor"].is_string());
    assert_eq!(data["orders"]["nodes"], json!([null]));
    assert_eq!(data["orders"]["metadata"][0]["id"], id.to_string());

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

#[tokio::test]
async fn lists_are_relay_connections() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    for name in ["ada", "bob", "cy"] {
        app.sign_up(&format!("{name}@example.com")).await;
    }
    let query = "query($first: Int, $after: String, $last: Int, $before: String) {
        users(first: $first, after: $after, last: $last, before: $before) {
            edges { cursor node { email } }
            pageInfo { hasNextPage hasPreviousPage startCursor endCursor }
        }
    }";
    let page = |variables: serde_json::Value| {
        let app = &app;
        let admin = &admin;
        async move {
            let response = app.graphql_as(admin, query, variables).await;
            assert!(response.get("errors").is_none(), "{response}");
            response["data"]["users"].clone()
        }
    };
    let emails = |page: &serde_json::Value| -> Vec<String> {
        let edges = page["edges"].as_array().expect("edges");
        edges
            .iter()
            .map(|edge| edge["node"]["email"].as_str().expect("an email").to_owned())
            .collect()
    };

    let first = page(json!({ "first": 3 })).await;
    assert_eq!(first["pageInfo"]["hasNextPage"], true);
    assert_eq!(first["pageInfo"]["hasPreviousPage"], false);
    assert_eq!(first["pageInfo"]["endCursor"], first["edges"][2]["cursor"]);

    let rest = page(json!({ "first": 3, "after": first["pageInfo"]["endCursor"] })).await;
    assert_eq!(emails(&rest).len(), 1);
    assert_eq!(rest["pageInfo"]["hasNextPage"], false);
    assert_eq!(rest["pageInfo"]["hasPreviousPage"], true);

    let last = page(json!({ "last": 1 })).await;
    assert_eq!(emails(&last), emails(&rest), "the last user, from the end");
    let back = page(json!({ "last": 3, "before": last["pageInfo"]["startCursor"] })).await;
    assert_eq!(emails(&back), emails(&first));

    for (variables, reason) in [
        (json!({ "first": 2, "last": 2 }), "page.invalid_cursor"),
        (json!({ "after": "not-a-cursor" }), "page.invalid_cursor"),
        (json!({ "first": -1 }), "page.invalid_limit"),
        (json!({ "last": 101 }), "page.invalid_limit"),
    ] {
        let refused = app.graphql_as(&admin, query, variables.clone()).await;
        let error = &refused["errors"][0]["extensions"];
        assert_eq!(error["code"], "BAD_USER_INPUT", "{variables}");
        assert_eq!(error["reason"], reason, "{variables}");
    }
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

    let orders = app.graphql("{ orders { nodes { id } } }", json!({})).await;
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
async fn support_reads_another_users_profile_and_orders_and_a_customer_cannot() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let support = app.user_with_role("support@example.com", "support").await;
    app.graphql_as(
        &ada,
        "mutation { placeOrder(input: { totalCents: 1500 }) { id } }",
        json!({}),
    )
    .await;
    let profile = "query($id: UUID!) { user(id: $id) { email } }";
    let orders = "query($id: UUID!) { orders(customerId: $id) { nodes { totalCents } } }";
    let ada_id = json!({ "id": ada.id });

    let read = app.graphql_as(&support, profile, ada_id.clone()).await;
    let listed = app.graphql_as(&support, orders, ada_id.clone()).await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(read["data"]["user"]["email"], "ada@example.com");
    assert!(listed.get("errors").is_none(), "{listed}");
    assert_eq!(listed["data"]["orders"]["nodes"][0]["totalCents"], 1500);

    let hidden = app.graphql_as(&bob, profile, ada_id.clone()).await;
    let refused = app.graphql_as(&bob, orders, ada_id).await;
    assert!(
        hidden["data"]["user"].is_null(),
        "another customer's profile is hidden: {hidden}"
    );
    assert_eq!(
        refused["errors"][0]["extensions"]["reason"], "authorization.denied",
        "{refused}"
    );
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

#[tokio::test]
async fn a_request_runs_one_costly_field_whatever_its_aliases() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;
    let sent = app.emails().await.len();

    let response = app
        .graphql(
            r#"mutation {
                first: requestPasswordReset(email: "ada@example.com")
                second: requestPasswordReset(email: "ada@example.com")
                third: requestPasswordReset(email: "ada@example.com")
            }"#,
            json!({}),
        )
        .await;

    let error = &response["errors"][0];
    assert_eq!(error["path"], json!(["second"]), "{response}");
    assert_eq!(error["extensions"]["code"], "BAD_USER_INPUT");
    assert_eq!(
        error["extensions"]["reason"],
        "graphql.too_many_costly_fields"
    );
    assert_eq!(app.emails().await.len(), sent + 1, "one link, not three");
}

#[tokio::test]
async fn a_batch_tries_one_password() {
    let app = TestApp::in_memory().await;
    app.sign_up("ada@example.com").await;
    let sign_in = |password: &str| {
        json!({
            "query": "mutation($input: SignInInput!) { signIn(input: $input) { userId } }",
            "variables": { "input": { "email": "ada@example.com", "password": password } },
        })
    };
    let guesses: Vec<Value> = ["guess number one", "guess number two", PASSWORD]
        .into_iter()
        .map(sign_in)
        .collect();

    let response = app.post_raw("/graphql", &json!(guesses).to_string()).await;

    assert_eq!(response.status, StatusCode::OK);
    let refused = response
        .body
        .as_array()
        .expect("a response for each operation")
        .iter()
        .filter(|one| one["errors"][0]["extensions"]["reason"] == "graphql.too_many_costly_fields")
        .count();
    assert_eq!(refused, 2, "{}", response.body);
}

#[tokio::test]
async fn a_request_signs_out_of_the_other_sessions_once() {
    let app = TestApp::in_memory().await;
    let here = app.sign_up("ada@example.com").await;
    let there = app.sign_in("ada@example.com", PASSWORD).await.body;

    let response = app
        .graphql(
            r#"mutation($token: String!) {
                first: signOutOtherSessions(refreshToken: $token)
                second: signOutOtherSessions(refreshToken: $token)
            }"#,
            json!({ "token": here.refresh_token }),
        )
        .await;

    let error = &response["errors"][0];
    assert_eq!(error["path"], json!(["second"]), "{response}");
    assert_eq!(
        error["extensions"]["reason"],
        "graphql.too_many_costly_fields"
    );
    let ended = json!({ "refreshToken": there["refreshToken"] });
    let refreshed = app.post("/api/v1/auth/refresh", ended).await;
    assert_eq!(refreshed.status, StatusCode::UNAUTHORIZED, "the first ran");
}

#[tokio::test]
async fn a_request_changes_a_password_once() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let [new, newer] = [(); 2].map(|()| Uuid::now_v7().to_string());

    let response = app
        .graphql_as(
            &ada,
            r#"mutation($once: ChangePasswordInput!, $again: ChangePasswordInput!) {
                first: changePassword(input: $once) { userId }
                second: changePassword(input: $again) { userId }
            }"#,
            json!({
                "once": { "currentPassword": PASSWORD, "newPassword": new },
                "again": { "currentPassword": new, "newPassword": newer },
            }),
        )
        .await;

    let error = &response["errors"][0];
    assert_eq!(error["path"], json!(["second"]), "{response}");
    assert_eq!(
        error["extensions"]["reason"],
        "graphql.too_many_costly_fields"
    );
    let signed_in = app.sign_in("ada@example.com", &new).await;
    assert_eq!(signed_in.status, StatusCode::OK, "the first ran");
}

#[tokio::test]
async fn a_batch_holds_up_to_ten_operations() {
    let app = TestApp::in_memory().await;
    let batch = |len: usize| json!(vec![json!({ "query": "{ __typename }" }); len]).to_string();

    let ten = app.post_raw("/graphql", &batch(10)).await;
    let eleven = app.post_raw("/graphql", &batch(11)).await;

    assert_eq!(ten.status, StatusCode::OK);
    assert_eq!(ten.body.as_array().map(Vec::len), Some(10));
    assert_eq!(eleven.status, StatusCode::PAYLOAD_TOO_LARGE, "{eleven:?}");
    assert_eq!(eleven.body["code"], "graphql.batch_too_long");
}

/// Sends `query`, with `variables`, and says whether it was refused as too
/// large before async-graphql read it.
async fn refused_as_too_large(app: &TestApp, query: &str, variables: Value) -> bool {
    let body = json!({ "query": query, "variables": variables }).to_string();
    let response = app.post_raw("/graphql", &body).await;
    match response.status {
        StatusCode::PAYLOAD_TOO_LARGE => {
            assert_eq!(
                response.body["code"], "graphql.query_too_large",
                "{response:?}"
            );
            true
        }
        StatusCode::OK => false,
        _ => panic!("neither refused nor answered: {response:?}"),
    }
}

#[tokio::test]
async fn fragments_are_measured_before_async_graphql_expands_them() {
    let app = TestApp::in_memory().await;
    // Each fragment spreads the next three times: 3^30 selections in 1 KB.
    let mut spread = String::from("{ ...f0 }\n");
    for i in 0..30 {
        let next = i + 1;
        spread += &format!("fragment f{i} on Query {{ ...f{next} ...f{next} ...f{next} }}\n");
    }
    spread += "fragment f30 on Query { __typename }";
    // No operation spreads these, and each goes a call deeper.
    let mut chained = String::from("{ __typename }\n");
    for i in 0..1_000 {
        chained += &format!("fragment f{i} on Query {{ a ...f{} }}\n", i + 1);
    }
    chained += "fragment f10000 on Query { a }";

    assert!(refused_as_too_large(&app, &spread, json!({})).await);
    assert!(refused_as_too_large(&app, &chained, json!({})).await);
    assert!(
        !refused_as_too_large(
            &app,
            "{ ...F ...F } fragment F on Query { enabledFeatures }",
            json!({})
        )
        .await
    );
}

#[tokio::test]
async fn a_value_nested_too_deep_is_refused_before_it_is_parsed() {
    let app = TestApp::in_memory().await;
    // Braces and parentheses are two levels: 62 brackets reach 64.
    let nested = |depth: usize| {
        format!(
            "{{ enabledFeatures @include(if: {}true{}) }}",
            "[".repeat(depth),
            "]".repeat(depth)
        )
    };

    assert!(!refused_as_too_large(&app, &nested(62), json!({})).await);
    assert!(refused_as_too_large(&app, &nested(63), json!({})).await);
    assert!(refused_as_too_large(&app, &nested(3_000), json!({})).await);
}

#[tokio::test]
async fn a_block_string_left_open_is_refused_before_it_is_parsed() {
    let app = TestApp::in_memory().await;
    // async-graphql's parser reads `"""a"` as two strings, and nests the
    // list after them, which a scan for nesting would read as a string.
    let hidden = format!(
        r#"{{ enabledFeatures @include(if: ["""a" {}true{} ]) }}"#,
        "[".repeat(3_000),
        "]".repeat(3_000)
    );
    // It looks for the end of each `"""` as far as the end of the query.
    let slow = format!(
        "{{ enabledFeatures @include(if: [{}]) }}",
        r#""""x\\""#.repeat(4_000)
    );

    for query in [hidden, slow] {
        let body = json!({ "query": query }).to_string();
        let response = app.post_raw("/graphql", &body).await;

        assert_eq!(
            response.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{response:?}"
        );
        assert_eq!(response.body["code"], "request.invalid_body");
    }
}

#[tokio::test]
async fn a_request_holds_up_to_a_hundred_conflicts_between_fields() {
    let app = TestApp::in_memory().await;
    // Each later `x` names another field than the first.
    let conflicts = |n: usize| {
        format!(
            "{{ __typename }} fragment F on Query {{ x: __typename{} }}",
            " x: enabledFeatures".repeat(n)
        )
    };

    assert!(!refused_as_too_large(&app, &conflicts(100), json!({})).await);
    assert!(refused_as_too_large(&app, &conflicts(101), json!({})).await);
}

#[tokio::test]
async fn a_query_that_async_graphql_would_answer_with_millions_of_errors_is_refused() {
    let app = TestApp::in_memory().await;
    // Each later `a` lacks the first's 1,000 arguments: 2 million conflicts,
    // each an error, in 13 KB.
    let arguments: Vec<String> = (0..1_000).map(|i| format!("x{i}: 1")).collect();
    let arguments = format!(
        "{{ __typename }} fragment F on Query {{ a({}){} }}",
        arguments.join(", "),
        " a".repeat(2_000)
    );
    // A name of 2 KiB, which each conflict's error would repeat.
    let name = format!(
        "{{ __typename }} fragment F on Query {{ a: {}{} }}",
        "z".repeat(2 * 1024),
        " a: b".repeat(1_000)
    );

    assert!(refused_as_too_large(&app, &arguments, json!({})).await);
    assert!(refused_as_too_large(&app, &name, json!({})).await);
}

#[tokio::test]
async fn a_variable_counts_its_value_at_each_place_it_is_used() {
    let app = TestApp::in_memory().await;
    let fields: Vec<String> = (0..100)
        .map(|i| format!("t{i}: __typename @include(if: $v)"))
        .collect();
    let query = format!("query($v: Boolean!) {{ {} }}", fields.join(" "));

    assert!(!refused_as_too_large(&app, &query, json!({ "v": true })).await);
    assert!(refused_as_too_large(&app, &query, json!({ "v": vec![0; 100] })).await);
}

#[tokio::test]
async fn a_request_asks_for_up_to_fifty_fields_of_query_and_mutation() {
    let app = TestApp::in_memory().await;
    let aliases = |len: usize| {
        let fields: Vec<String> = (0..len).map(|i| format!("f{i}: enabledFeatures")).collect();
        json!({ "query": format!("{{ {} }}", fields.join(" ")) })
    };
    let typenames: Vec<String> = (0..100).map(|i| format!("t{i}: __typename")).collect();

    let fifty = app.post_raw("/graphql", &aliases(50).to_string()).await;
    let fifty_one = app.post_raw("/graphql", &aliases(51).to_string()).await;
    let batch = app
        .post_raw("/graphql", &json!(vec![aliases(5); 10]).to_string())
        .await;
    let batch_and_one = app
        .post_raw(
            "/graphql",
            &json!([vec![aliases(5); 9], vec![aliases(6)]].concat()).to_string(),
        )
        .await;
    let typename = app
        .post_raw(
            "/graphql",
            &json!({ "query": format!("{{ {} }}", typenames.join(" ")) }).to_string(),
        )
        .await;

    assert_eq!(fifty.status, StatusCode::OK, "{fifty:?}");
    assert_eq!(fifty.body["data"]["f49"], json!([]), "{fifty:?}");
    assert_eq!(
        fifty_one.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{fifty_one:?}"
    );
    assert_eq!(fifty_one.body["code"], "graphql.too_many_fields");
    assert_eq!(batch.status, StatusCode::OK, "{batch:?}");
    assert_eq!(batch_and_one.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(batch_and_one.body["code"], "graphql.too_many_fields");
    assert_eq!(
        typename.status,
        StatusCode::OK,
        "__typename reads nothing: {typename:?}"
    );
}

/// Each item of a list has every field that is asked of it, under each of the
/// names that it is asked for by: the second answer would hold hundreds of
/// thousands of values, for a query of 13 KB.
#[tokio::test]
async fn an_operation_whose_answer_would_take_too_much_memory_fails() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("root@example.com").await;
    let documents = |names: usize| {
        let named: String = (0..names).map(|i| format!("d{i}: document ")).collect();
        format!("{{ policies {{ {named} }} }}")
    };

    let some = app.graphql_as(&admin, &documents(10), json!({})).await;
    let many = app.graphql_as(&admin, &documents(900), json!({})).await;

    assert_eq!(some["errors"], Value::Null);
    let last = &some["data"]["policies"][0]["d9"];
    assert!(last["Statement"].is_array(), "{last}");
    assert_eq!(many["data"], Value::Null);
    let errors = many["errors"].as_array().expect("there is one");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["path"], json!(["policies"]));
    let error = &errors[0]["extensions"];
    assert_eq!(error["code"], "BAD_USER_INPUT");
    assert_eq!(error["reason"], "graphql.answer_too_large");
}

/// Its caller has to know, or would make it again.
#[tokio::test]
async fn a_change_whose_answer_is_too_large_is_saved_and_said_to_be() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("root@example.com").await;
    let resource = format!("urn:bento::access:policy/{}", "x".repeat(16_000));
    let statement =
        json!({ "Effect": "Allow", "Action": "access:GetPolicy", "Resource": resource });
    let named: String = (0..600).map(|i| format!("d{i}: document ")).collect();
    let mutation = format!(
        r#"mutation($document: JSON!) {{
            a: putPolicy(name: "a", input: {{ document: $document }}) {{ {named} }}
            b: putPolicy(name: "b", input: {{ document: $document }}) {{ name }}
        }}"#
    );

    let document = json!({ "document": { "Statement": statement } });
    let answer = app.graphql_as(&admin, &mutation, document).await;

    let errors = answer["errors"].as_array().expect("there are two");
    assert_eq!(errors.len(), 2);
    for (error, path, reason, status) in [
        (&errors[0], "a", "graphql.answer_left_out", StatusCode::OK),
        (
            &errors[1],
            "b",
            "graphql.answer_too_large",
            StatusCode::NOT_FOUND,
        ),
    ] {
        assert_eq!(error["path"], json!([path]));
        assert_eq!(error["extensions"]["reason"], reason);
        let policy = format!("/api/v1/policies/{path}");
        assert_eq!(app.get_as(&admin, &policy).await.status, status, "{path}");
    }
    let cause = &errors[0]["extensions"]["cause"];
    assert_eq!(cause, "graphql.answer_too_large");
}

/// Then its caller may send it again, for less.
#[tokio::test]
async fn a_change_that_asks_for_too_large_an_answer_is_not_made() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("root@example.com").await;
    let names = |i| format!("{}{i}: name ", "n".repeat(1000));
    let names: String = (0..40).map(names).collect();
    let spreads = "...F ".repeat(200);
    let put = format!(
        r#"mutation($document: JSON!) {{
            putPolicy(name: "a", input: {{ document: $document }}) {{ {spreads} }}
        }}
        fragment F on Policy {{ {names} }}"#
    );
    let statement = json!({ "Effect": "Allow", "Action": "access:GetPolicy", "Resource": "*" });
    let document = json!({ "document": { "Statement": statement } });
    let batch = json!([{ "query": "{ __typename }" }, { "query": put, "variables": document }]);

    let refused = app.post_as(&admin, "/graphql", batch).await;

    assert_eq!(refused.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(refused.body["code"], "graphql.answer_too_large");
    let policy = app.get_as(&admin, "/api/v1/policies/a").await;
    assert_eq!(policy.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn a_body_over_64_kib_is_refused_unread() {
    let app = TestApp::in_memory().await;
    let body = |len: usize| {
        let query = r#"{"query": "{ __typename }"}"#;
        format!("{query}{}", " ".repeat(len - query.len()))
    };

    let at_the_limit = app.post_raw("/graphql", &body(64 * 1024)).await;
    let over = app.post_raw("/graphql", &body(64 * 1024 + 1)).await;

    assert_eq!(at_the_limit.status, StatusCode::OK, "{at_the_limit:?}");
    assert_eq!(over.status, StatusCode::PAYLOAD_TOO_LARGE, "{over:?}");
    assert_eq!(over.body["code"], "request.too_large");
}

#[tokio::test]
async fn a_body_that_is_not_graphql_gets_a_problem_response() {
    let app = TestApp::in_memory().await;

    let response = app.post_raw("/graphql", "{ \"query\": ").await;

    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.content_type.as_deref(),
        Some("application/problem+json")
    );
    assert_eq!(response.body["code"], "request.invalid_body");
}
