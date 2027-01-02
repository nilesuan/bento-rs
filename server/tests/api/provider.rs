//! An identity provider keeping the accounts: the app checks its tokens
//! over OpenID Connect, against a provider served on 127.0.0.1.

use axum::http::StatusCode;
use framework::{InMemory, Settings};
use identity_application::ProviderSettings;
use identity_infrastructure::testing::FakeProvider;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::support::{TestApp, TestUser};

/// A user of `provider`, as a client holding its token sees them.
fn user(provider: &FakeProvider, subject: &str) -> TestUser {
    TestUser::with_token(&format!("{subject}@example.com"), provider.token(subject))
}

/// The same, whose token also says that `claim` is `held`.
fn user_with(provider: &FakeProvider, subject: &str, claim: &str, held: &Value) -> TestUser {
    let mut claims = provider.claims(subject);
    claims[claim] = held.clone();
    TestUser::with_token(&format!("{subject}@example.com"), provider.sign(&claims))
}

/// Checks that `caller`, whose token is good, gets 403 `code` whatever the
/// route: over REST, over GraphQL, and where anyone may call. The probes
/// alone answer them as they answer anyone.
async fn assert_let_in_nowhere(app: &TestApp, caller: &TestUser, code: &str) {
    let query = json!({ "query": "{ enabledFeatures }" });
    for refused in [
        app.get_as(caller, "/api/v1/users/me").await,
        app.post_as(caller, "/graphql", query).await,
        app.get_as(caller, "/api/v1/features/enabled").await,
    ] {
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{refused:?}");
        assert_eq!(refused.body["code"], code, "{}", caller.email);
    }
    let probe = app.get_as(caller, "/health/live").await;
    assert_eq!(probe.status, StatusCode::OK, "{probe:?}");
}

#[tokio::test]
async fn a_user_of_the_provider_calls_the_api_with_its_token() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = user(&provider, "ada");

    let me = app.get_as(&ada, "/api/v1/users/me").await;

    assert_eq!(me.status, StatusCode::OK, "{me:?}");
    assert_eq!(me.body["email"], "ada@example.com");
    assert_eq!(me.body["name"], "Ada Lovelace");
    let id = me.body["id"].as_str().expect("an id").to_owned();
    let again = app
        .get_as(&user(&provider, "ada"), "/api/v1/users/me")
        .await;
    assert_eq!(
        again.body["id"],
        id.as_str(),
        "the same account, with a new token"
    );
    let bob = app
        .get_as(&user(&provider, "bob"), "/api/v1/users/me")
        .await;
    assert_ne!(bob.body["id"], id.as_str());
}

#[tokio::test]
async fn its_users_are_users_like_any_other() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = user(&provider, "ada");

    // Only the users module, which every project keeps: removing the orders
    // example leaves this test as it is.
    let listing = app.get_as(&ada, "/api/v1/users").await;
    assert_eq!(listing.status, StatusCode::FORBIDDEN, "{listing:?}");

    let me = app.get_as(&ada, "/api/v1/users/me").await;
    let id = Uuid::parse_str(me.body["id"].as_str().expect("an id")).expect("a UUID");
    app.give_role(id, "admin").await;

    let listing = app.get_as(&ada, "/api/v1/users").await;
    assert_eq!(listing.status, StatusCode::OK, "roles apply to them too");
}

#[tokio::test]
async fn behind_a_provider_the_one_list_of_changes_holds_access_records() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = user(&provider, "ada");
    let me = app.get_as(&ada, "/api/v1/users/me").await;
    let id = Uuid::parse_str(me.body["id"].as_str().expect("an id")).expect("a UUID");
    app.give_role(id, "admin").await;

    let changes = app.get_as(&ada, "/api/v1/audit/changes").await;

    assert_eq!(changes.status, StatusCode::OK, "{changes:?}");
    let items = changes.body["items"].as_array().expect("items");
    assert!(!items.is_empty(), "{changes:?}");
    assert!(
        items.iter().all(|change| change["action"]
            .as_str()
            .is_some_and(|action| action.starts_with("access:"))),
        "identity keeps no records behind a provider: {changes:?}"
    );
    let identity = app.get_as(&ada, "/api/v1/identity/changes").await;
    assert_eq!(
        identity.body["code"], "identity.provider_managed",
        "{identity:?}"
    );
}

#[tokio::test]
async fn the_account_flows_are_the_providers() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;

    for (uri, body) in [
        (
            "/api/v1/auth/sign-up",
            json!({ "email": "ada@example.com", "name": "Ada", "password": "correct horse battery staple" }),
        ),
        (
            "/api/v1/auth/sign-in",
            json!({ "email": "ada@example.com", "password": "correct horse battery staple" }),
        ),
        ("/api/v1/auth/refresh", json!({ "refreshToken": "made up" })),
        (
            "/api/v1/auth/sign-out-others",
            json!({ "refreshToken": "made up" }),
        ),
        (
            "/api/v1/auth/request-password-reset",
            json!({ "email": "ada@example.com" }),
        ),
        (
            "/api/v1/auth/change-password",
            json!({ "currentPassword": "x", "newPassword": "y" }),
        ),
    ] {
        let response = app.post(uri, body).await;

        assert_eq!(
            response.status,
            StatusCode::NOT_FOUND,
            "{uri}: {response:?}"
        );
        assert_eq!(response.body["code"], "identity.provider_managed", "{uri}");
    }
    for mutation in [
        "mutation { signIn(input: { email: \"ada@example.com\", password: \"x\" }) { accessToken } }",
        "mutation { signOutOtherSessions(refreshToken: \"made up\") }",
        "mutation { changePassword(input: { currentPassword: \"x\", newPassword: \"y\" }) { userId } }",
    ] {
        let response = app.graphql(mutation, json!({})).await;

        let error = &response["errors"][0];
        assert_eq!(error["extensions"]["code"], "NOT_FOUND", "{response}");
        assert_eq!(error["extensions"]["reason"], "identity.provider_managed");
    }
}

#[tokio::test]
async fn tokens_it_did_not_sign_for_this_api_are_refused() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let mut claims = provider.claims("ada");
    claims["aud"] = json!("another-api");
    let other_api = TestUser::with_token("ada@example.com", provider.sign(&claims));
    let other_provider = FakeProvider::start().await;

    for caller in [other_api, user(&other_provider, "ada")] {
        let me = app.get_as(&caller, "/api/v1/users/me").await;

        assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
        assert_eq!(
            me.headers["www-authenticate"],
            r#"Bearer error="invalid_token""#
        );
    }
}

#[tokio::test]
async fn an_account_needs_a_confirmed_email_address() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let mut claims = provider.claims("ada");
    claims["email"] = serde_json::Value::Null;
    let without = TestUser::with_token("ada@example.com", provider.sign(&claims));
    let mut claims = provider.claims("bob");
    claims["email_verified"] = json!(false);
    let unconfirmed = TestUser::with_token("bob@example.com", provider.sign(&claims));
    let mut claims = provider.claims("eve");
    claims
        .as_object_mut()
        .expect("claims")
        .remove("email_verified");
    let silent = TestUser::with_token("eve@example.com", provider.sign(&claims));

    for (caller, code) in [
        (without, "identity.email_required"),
        (unconfirmed, "identity.email_unverified"),
        (silent, "identity.email_unverified"),
    ] {
        assert_let_in_nowhere(&app, &caller, code).await;
    }
}

/// `AUTH_OIDC_REQUIRED_CLAIM=tenant=employees` (ADR 0230).
#[tokio::test]
async fn only_those_whose_token_has_the_required_claim_come_in_and_get_an_account() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider_requiring(&provider, "tenant", "employees").await;
    let ada = user_with(&provider, "ada", "tenant", &json!("employees"));
    let bob = user_with(&provider, "bob", "tenant", &json!(["all", "employees"]));

    for held in [
        json!("customers"),
        json!("Employees"),
        json!("employees-of-a-customer"),
        json!(["customers"]),
        json!([]),
        json!(7),
        json!({ "employees": true }),
        json!(null),
    ] {
        let eve = user_with(&provider, "eve", "tenant", &held);
        assert_let_in_nowhere(&app, &eve, "identity.account_not_allowed").await;
    }
    let silent = user(&provider, "mallory");
    assert_let_in_nowhere(&app, &silent, "identity.account_not_allowed").await;
    let me = app.get_as(&silent, "/api/v1/users/me").await;
    let told = me.body["detail"].as_str().expect("a detail");
    assert!(
        !told.contains("tenant") && !told.contains("employees"),
        "how to get in is not theirs to know: {told}"
    );

    for employee in [&ada, &bob] {
        let me = app.get_as(employee, "/api/v1/users/me").await;
        assert_eq!(me.status, StatusCode::OK, "{me:?}");
        let id = Uuid::parse_str(me.body["id"].as_str().expect("an id")).expect("a UUID");
        app.give_role(id, "admin").await;
    }
    let everyone = app.get_as(&ada, "/api/v1/users").await;
    let addresses: Vec<_> = everyone.body["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|user| user["email"].as_str().expect("an address"))
        .collect();
    assert_eq!(
        addresses.len(),
        2,
        "no account for the others: {addresses:?}"
    );
}

#[tokio::test]
async fn whoever_is_taken_out_of_the_required_group_is_refused_with_their_next_token() {
    const GROUPS: &str = "cognito:groups";
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider_requiring(&provider, GROUPS, "employees").await;
    let ada_of = |groups| user_with(&provider, "ada", GROUPS, &groups);
    let hired = ada_of(json!(["employees", "readers"]));
    let me = app.get_as(&hired, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");

    let gone = ada_of(json!(["readers"]));
    assert_let_in_nowhere(&app, &gone, "identity.account_not_allowed").await;

    let back = app
        .get_as(&ada_of(json!(["employees"])), "/api/v1/users/me")
        .await;
    assert_eq!(back.status, StatusCode::OK, "{back:?}");
    assert_eq!(back.body["id"], me.body["id"], "her account of before");
}

/// The claim is asked for besides the audience, not in its place.
#[tokio::test]
async fn the_required_claim_lets_in_no_token_for_another_api() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider_requiring(&provider, "tenant", "employees").await;
    for held in ["employees", "customers"] {
        let mut claims = provider.claims("ada");
        claims["tenant"] = json!(held);
        claims["aud"] = json!("another-api");
        let ada = TestUser::with_token("ada@example.com", provider.sign(&claims));

        let me = app.get_as(&ada, "/api/v1/users/me").await;

        assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{me:?}");
        assert_eq!(
            me.headers["www-authenticate"],
            r#"Bearer error="invalid_token""#
        );
    }
}

#[tokio::test]
async fn an_address_that_only_looks_like_someones_gets_no_account() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    // The provider has confirmed it, and it is shown the same as Ada's: it
    // holds a zero-width space.
    let mut claims = provider.claims("eve");
    claims["email"] = json!("ada\u{200b}@example.com");
    let eve = TestUser::with_token("eve@example.com", provider.sign(&claims));

    let me = app.get_as(&eve, "/api/v1/users/me").await;

    assert_eq!(me.status, StatusCode::UNPROCESSABLE_ENTITY, "{me:?}");
    assert_eq!(me.body["code"], "users.invalid_email");
}

#[tokio::test]
async fn a_provider_said_to_confirm_every_address_is_trusted_when_its_token_does_not_say() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider_trusted(
        &provider,
        ProviderSettings {
            email_always_verified: true,
        },
    )
    .await;
    let mut claims = provider.claims("eve");
    claims
        .as_object_mut()
        .expect("claims")
        .remove("email_verified");
    let silent = TestUser::with_token("eve@example.com", provider.sign(&claims));
    let mut claims = provider.claims("bob");
    claims["email_verified"] = json!(false);
    let unconfirmed = TestUser::with_token("bob@example.com", provider.sign(&claims));

    let eve = app.get_as(&silent, "/api/v1/users/me").await;
    let bob = app.get_as(&unconfirmed, "/api/v1/users/me").await;

    assert_eq!(eve.status, StatusCode::OK, "{eve:?}");
    assert_eq!(eve.body["email"], "eve@example.com");
    assert_eq!(bob.status, StatusCode::FORBIDDEN, "{bob:?}");
    assert_eq!(
        bob.body["code"], "identity.email_unverified",
        "a token that says no is still refused"
    );
}

#[tokio::test]
async fn the_app_does_not_start_when_the_provider_cannot_be_reached() {
    let provider = FakeProvider::start().await;
    let settings = provider.settings();
    drop(provider);

    let err = server::program()
        .in_memory(InMemory {
            settings: Settings::for_tests().with_provider(settings),
            ..InMemory::default()
        })
        .await
        .err()
        .expect("refused to start");

    assert!(
        format!("{err:#}").contains("setting up the identity provider"),
        "{err:#}"
    );
}

#[tokio::test]
async fn modules_that_check_no_tokens_start_while_the_provider_cannot_be_reached() {
    let provider = FakeProvider::start().await;
    let settings = provider.settings();
    drop(provider);

    let started = server::program()
        .in_memory(InMemory {
            settings: Settings::for_tests()
                .with_provider(settings)
                .checking_no_tokens(),
            ..InMemory::default()
        })
        .await;

    assert!(started.is_ok(), "{:#}", started.err().expect("an error"));
}
