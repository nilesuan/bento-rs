//! Connected apps, end to end (ADR 0165): a person lets an app, such as an
//! AI assistant, into their account, on this server's own page, and its
//! calls then run as them, with new tokens that it gets by itself, until
//! they disconnect it, or sign out everywhere else.
//!
//! No route takes an app's token yet, so these tests ask identity whom one
//! names, as a route would. What the page's script does in a browser, no
//! test here can show: they check what it calls, and that nothing else runs.

use std::collections::BTreeSet;

use axum::{
    body::Body,
    http::{HeaderName, Method, StatusCode, header},
};
use identity_api::{AUTHORIZE_PATH, METADATA_PATH};
use identity_infrastructure::testing::FakeProvider;
use kernel::TimeDelta;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    pages::{attribute, hashes, policy, tags},
    service_accounts::token,
    support::{
        APP, APP_CHALLENGE, APP_RESOURCE, APP_RETURN, APP_VERIFIER, CLIENT_IP_HEADER, PASSWORD,
        TestApp, TestResponse, TestUser,
    },
};

/// What the page calls.
const AUTHORIZE: &str = "/api/v1/auth/authorize";

/// Where a person's connected apps are.
pub const APPS: &str = "/api/v1/auth/connected-apps";

/// The query that the app opens the page with, as it should be but for
/// `changes`: the new value of a parameter, or `None` to leave it out.
fn request(changes: &[(&str, Option<&str>)]) -> String {
    let mut parameters = vec![
        ("response_type", "code"),
        ("client_id", APP),
        ("redirect_uri", APP_RETURN),
        ("code_challenge", APP_CHALLENGE),
        ("code_challenge_method", "S256"),
        ("resource", APP_RESOURCE),
        ("state", "a state"),
    ];
    for &(name, value) in changes {
        parameters.retain(|(own, _)| *own != name);
        parameters.extend(value.map(|value| (name, value)));
    }
    serde_urlencoded::to_string(parameters).expect("a query")
}

/// What the page asks before it shows anything.
async fn asks(app: &TestApp, request: &str) -> TestResponse {
    app.get(&format!("{AUTHORIZE}?{request}")).await
}

/// What the page sends once the person says yes, with their password.
async fn says_yes(app: &TestApp, request: &str, email: &str, typed: &str) -> TestResponse {
    let person = json!({ "email": email, "password": typed });
    app.post(&format!("{AUTHORIZE}?{request}"), person).await
}

/// The app's tokens, from the token endpoint's `answer`.
pub struct Tokens {
    pub access: String,
    refresh: String,
}

impl Tokens {
    fn of(answer: &TestResponse) -> Self {
        assert_eq!(answer.status, StatusCode::OK, "{answer:?}");
        let field = |name: &str| answer.body[name].as_str().expect("a token").to_owned();
        Self {
            access: field("access_token"),
            refresh: field("refresh_token"),
        }
    }
}

/// The app exchanges its code.
async fn exchange(app: &TestApp, code: &str) -> TestResponse {
    let form = serde_urlencoded::to_string([
        ("grant_type", "authorization_code"),
        ("client_id", APP),
        ("code", code),
        ("code_verifier", APP_VERIFIER),
        ("redirect_uri", APP_RETURN),
        ("resource", APP_RESOURCE),
    ]);
    token(app, &form.expect("a form"), None).await
}

/// The app exchanges its refresh token.
async fn refresh(app: &TestApp, refresh_token: &str) -> TestResponse {
    let form = serde_urlencoded::to_string([
        ("grant_type", "refresh_token"),
        ("client_id", APP),
        ("refresh_token", refresh_token),
        ("resource", APP_RESOURCE),
    ]);
    token(app, &form.expect("a form"), None).await
}

/// The code that `user` sends the app, by saying yes.
async fn code_of(app: &TestApp, user: &TestUser) -> String {
    let yes = says_yes(app, &request(&[]), &user.email, PASSWORD).await;
    assert_eq!(yes.status, StatusCode::OK, "{yes:?}");
    let back = yes.body["returnUrl"].as_str().expect("an address");
    let (_, query) = back.split_once("?code=").expect("a code");
    query.split('&').next().expect("a code").to_owned()
}

/// Connects the app to `user`'s account.
pub async fn connect(app: &TestApp, user: &TestUser) -> Tokens {
    let code = code_of(app, user).await;
    Tokens::of(&exchange(app, &code).await)
}

/// Whom the app's call runs as, with `access_token`, at the part of the API
/// that it was let into: `None` if that part would answer 401.
pub async fn caller(app: &TestApp, access_token: &str) -> Option<Uuid> {
    let authenticate = &app.modules().identity.authenticate;
    match authenticate.for_resource(access_token, APP_RESOURCE).await {
        Ok(actor) => Some(actor.user_id().expect("a person")),
        Err(err) => {
            assert_eq!(err.code(), "identity.invalid_token");
            None
        }
    }
}

/// Checks that `answer` gives the app nothing: it has to ask the person
/// again.
fn assert_no_grant(answer: &TestResponse) {
    assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{answer:?}");
    assert_eq!(answer.body["error"], "invalid_grant", "{answer:?}");
    assert!(answer.body.get("access_token").is_none(), "{answer:?}");
}

/// The apps that `user` sees, over REST.
pub async fn apps_of(app: &TestApp, user: &TestUser) -> Vec<Value> {
    let listed = app.get_as(user, APPS).await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    listed.body["items"].as_array().expect("a page").clone()
}

#[tokio::test]
async fn a_person_lets_an_app_in_and_its_calls_run_as_them() {
    let app = TestApp::with_apps().await;
    let ada = app.sign_up("ada@example.com").await;

    let asked = asks(&app, &request(&[])).await;
    assert_eq!(asked.status, StatusCode::OK, "{asked:?}");
    assert_eq!(asked.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        asked.body,
        json!({
            "host": "claude.ai",
            "name": "Claude",
            "resource": APP_RESOURCE,
            "returnsTo": "claude.ai",
            "returnsToThisComputer": false,
            "declineUrl": "https://claude.ai/callback?error=access_denied&state=a%20state\
                           &iss=https%3A%2F%2Fapi.example.com",
        })
    );
    assert!(apps_of(&app, &ada).await.is_empty(), "asking gives nothing");

    let yes = says_yes(&app, &request(&[]), "ada@example.com", PASSWORD).await;
    assert_eq!(yes.status, StatusCode::OK, "{yes:?}");
    assert_eq!(yes.headers[header::CACHE_CONTROL], "no-store");
    let back = yes.body["returnUrl"].as_str().expect("an address");
    let code = back
        .strip_prefix("https://claude.ai/callback?code=")
        .and_then(|rest| rest.strip_suffix("&state=a%20state&iss=https%3A%2F%2Fapi.example.com"))
        .expect("the app's address, with a code, then what it sent and who answers");

    let answer = exchange(&app, code).await;
    assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(answer.body["token_type"], "Bearer");
    assert_eq!(answer.body["expires_in"], 900);
    let first = Tokens::of(&answer);
    assert_eq!(caller(&app, &first.access).await, Some(ada.uuid()));

    // A quarter of an hour later it gets the next ones by itself.
    app.advance(TimeDelta::minutes(16));
    assert_eq!(caller(&app, &first.access).await, None, "it has expired");
    let next = Tokens::of(&refresh(&app, &first.refresh).await);
    assert_eq!(caller(&app, &next.access).await, Some(ada.uuid()));
    assert_ne!(next.refresh, first.refresh);
}

#[tokio::test]
async fn a_wrong_password_connects_nothing_and_says_what_signing_in_says() {
    let app = TestApp::with_apps().await;
    let ada = app.sign_up("ada@example.com").await;
    let guess = Uuid::now_v7().to_string();

    let wrong = says_yes(&app, &request(&[]), "ada@example.com", &guess).await;
    let nobody = says_yes(&app, &request(&[]), "bob@example.com", PASSWORD).await;

    let signing_in = app.sign_in("ada@example.com", &guess).await;
    for refused in [wrong, nobody] {
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{refused:?}");
        assert_eq!(refused.body, signing_in.body);
    }
    // Being signed in is not enough either: the password is.
    let signed_in = app
        .post_as(&ada, &format!("{AUTHORIZE}?{}", request(&[])), json!({}))
        .await;
    assert_eq!(
        signed_in.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{signed_in:?}"
    );
    assert!(apps_of(&app, &ada).await.is_empty());
}

#[tokio::test]
async fn what_the_app_gets_opens_nothing_but_what_it_asked_for() {
    let app = TestApp::with_apps().await;
    let ada = app.sign_up("ada@example.com").await;
    let phone = TestUser::from_session(
        "ada@example.com",
        &app.sign_in("ada@example.com", PASSWORD).await.body,
    );
    let tokens = connect(&app, &ada).await;
    let as_the_app = TestUser {
        access_token: tokens.access.clone(),
        refresh_token: tokens.refresh.clone(),
        ..ada.clone()
    };

    let rest = app.get_as(&as_the_app, "/api/v1/users/me").await;
    let query = json!({ "query": "{ me { id } }" });
    let graphql = app.post_as(&as_the_app, "/graphql", query).await;
    assert_eq!(rest.status, StatusCode::UNAUTHORIZED, "{rest:?}");
    assert_eq!(graphql.body["data"]["me"], Value::Null, "{graphql:?}");
    for refused in [rest, graphql] {
        assert_eq!(
            refused.headers[header::WWW_AUTHENTICATE],
            r#"Bearer error="invalid_token""#,
            "{refused:?}"
        );
    }
    // Nor is its refresh token a person's: it begins no session of theirs,
    // and ends none.
    let token = json!({ "refreshToken": tokens.refresh });
    for uri in ["/api/v1/auth/refresh", "/api/v1/auth/sign-out-others"] {
        let refused = app.post(uri, token.clone()).await;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{refused:?}");
        assert_eq!(refused.body["code"], "identity.invalid_refresh_token");
    }
    let me = app.get_as(&phone, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::OK, "{me:?}");

    // And a person's own opens no part that an app is let into.
    assert_eq!(caller(&app, &ada.access_token).await, None);
    assert_no_grant(&refresh(&app, &ada.refresh_token).await);
    assert_eq!(app.refresh(&ada).await.id, ada.id, "their session goes on");
    assert_eq!(caller(&app, &tokens.access).await, Some(ada.uuid()));
}

#[tokio::test]
async fn a_code_works_once_and_one_that_comes_back_ends_the_connection() {
    let app = TestApp::with_apps().await;
    let ada = app.sign_up("ada@example.com").await;

    let code = code_of(&app, &ada).await;
    app.advance(TimeDelta::seconds(61));
    assert_no_grant(&exchange(&app, &code).await);
    assert!(apps_of(&app, &ada).await.is_empty(), "it was never used");

    let code = code_of(&app, &ada).await;
    let tokens = Tokens::of(&exchange(&app, &code).await);
    assert_eq!(caller(&app, &tokens.access).await, Some(ada.uuid()));
    app.advance(TimeDelta::seconds(30));
    assert_no_grant(&exchange(&app, &code).await);

    assert_eq!(caller(&app, &tokens.access).await, None);
    assert_no_grant(&refresh(&app, &tokens.refresh).await);
    assert!(apps_of(&app, &ada).await.is_empty());
}

#[tokio::test]
async fn a_refresh_token_that_comes_back_ends_the_connection() {
    let app = TestApp::with_apps().await;
    let ada = app.sign_up("ada@example.com").await;
    let first = connect(&app, &ada).await;
    let next = Tokens::of(&refresh(&app, &first.refresh).await);
    app.advance(TimeDelta::seconds(30));

    assert_no_grant(&refresh(&app, &first.refresh).await);

    assert_eq!(caller(&app, &next.access).await, None);
    assert_no_grant(&refresh(&app, &next.refresh).await);
    assert!(apps_of(&app, &ada).await.is_empty());
}

/// What a person does that ends their app's connection.
#[derive(Debug, Clone, Copy)]
enum End {
    Disconnects,
    DisconnectsOverGraphQl,
    SignsOutElsewhere,
    ResetsPassword,
    ChangesPassword,
    IsDeleted,
}

#[tokio::test]
async fn an_app_is_out_at_once_however_its_connection_ends() {
    for end in [
        End::Disconnects,
        End::DisconnectsOverGraphQl,
        End::SignsOutElsewhere,
        End::ResetsPassword,
        End::ChangesPassword,
        End::IsDeleted,
    ] {
        let app = TestApp::with_apps().await;
        let ada = app.sign_up("ada@example.com").await;
        let admin = app.admin("admin@example.com").await;
        let tokens = connect(&app, &ada).await;
        assert_eq!(caller(&app, &tokens.access).await, Some(ada.uuid()));
        let id = apps_of(&app, &ada).await[0]["id"].clone();
        let id = id.as_str().expect("an id");

        match end {
            End::Disconnects => {
                let gone = app.delete_as(&ada, &format!("{APPS}/{id}")).await;
                assert_eq!(gone.status, StatusCode::NO_CONTENT, "{gone:?}");
            }
            End::DisconnectsOverGraphQl => {
                let disconnect = "mutation($id: UUID!) { disconnectApp(id: $id) }";
                let gone = app.graphql_as(&ada, disconnect, json!({ "id": id })).await;
                assert_eq!(gone["data"]["disconnectApp"], true, "{gone}");
            }
            End::SignsOutElsewhere => {
                let own = json!({ "refreshToken": ada.refresh_token });
                let out = app.post("/api/v1/auth/sign-out-others", own).await;
                assert_eq!(out.status, StatusCode::NO_CONTENT, "{out:?}");
            }
            End::ResetsPassword => {
                let email = json!({ "email": "ada@example.com" });
                app.post("/api/v1/auth/request-password-reset", email).await;
                let token = app.emailed_token("ada@example.com", "reset-password").await;
                let new = json!({ "token": token, "password": "a brand new passphrase" });
                let reset = app.post("/api/v1/auth/reset-password", new).await;
                assert_eq!(reset.status, StatusCode::NO_CONTENT, "{reset:?}");
            }
            End::ChangesPassword => {
                let change = json!({
                    "currentPassword": PASSWORD,
                    "newPassword": "a brand new passphrase",
                });
                let uri = "/api/v1/auth/change-password";
                let changed = app.post_as(&ada, uri, change).await;
                assert_eq!(changed.status, StatusCode::OK, "{changed:?}");
            }
            End::IsDeleted => {
                let uri = format!("/api/v1/users/{}", ada.id);
                let deleted = app.delete_as(&admin, &uri).await;
                assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");
            }
        }

        assert_eq!(caller(&app, &tokens.access).await, None, "{end:?}");
        assert_no_grant(&refresh(&app, &tokens.refresh).await);
        // What is kept of a user who was deleted, a job deletes.
        app.run_jobs().await;
        let listed = app
            .get_as(&admin, &format!("{APPS}?userId={}", ada.id))
            .await;
        assert_eq!(listed.body["items"], json!([]), "{end:?}: {listed:?}");
    }
}

#[tokio::test]
async fn people_see_and_disconnect_their_own_apps_and_nobody_elses() {
    let app = TestApp::with_apps().await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;
    let tokens = connect(&app, &ada).await;

    let own = apps_of(&app, &ada).await;
    let [connected] = &own[..] else {
        panic!("one app: {own:?}");
    };
    let id = connected["id"].as_str().expect("an id");
    assert_eq!(connected["userId"], ada.id.as_str());
    assert_eq!(connected["host"], "claude.ai");
    assert_eq!(connected["name"], "Claude");
    assert_eq!(connected["resource"], APP_RESOURCE);
    assert_eq!(connected["returnsTo"], "claude.ai");
    for time in ["connectedAt", "lastUsedAt", "expiresAt"] {
        assert!(connected[time].is_string(), "{time}: {connected}");
    }
    // The same over GraphQL, whose times end in `+00:00`.
    let listed = "query($of: UUID) { connectedApps(userId: $of) { nodes {
        id userId host name resource returnsTo connectedAt lastUsedAt expiresAt } } }";
    let over_graphql = app.graphql_as(&ada, listed, json!({})).await;
    let nodes = &over_graphql["data"]["connectedApps"]["nodes"];
    assert_eq!(
        nodes.to_string().replace("+00:00", "Z"),
        json!([connected]).to_string(),
        "{over_graphql}"
    );

    // Bob has none, may not see Ada's, and cannot tell that there is one.
    assert!(apps_of(&app, &bob).await.is_empty());
    let hers = app.get_as(&bob, &format!("{APPS}?userId={}", ada.id)).await;
    assert_eq!(hers.status, StatusCode::FORBIDDEN, "{hers:?}");
    let hers = app.graphql_as(&bob, listed, json!({ "of": ada.id })).await;
    assert_eq!(
        hers["errors"][0]["extensions"]["code"], "FORBIDDEN",
        "{hers}"
    );
    let real = app.delete_as(&bob, &format!("{APPS}/{id}")).await;
    let made_up = app
        .delete_as(&bob, &format!("{APPS}/{}", Uuid::now_v7()))
        .await;
    assert_eq!(real.status, StatusCode::NOT_FOUND, "{real:?}");
    assert_eq!(real.body["code"], "identity.unknown_connected_app");
    assert_eq!(real.body, made_up.body);
    let anonymous = app.get(APPS).await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED, "{anonymous:?}");
    assert_eq!(caller(&app, &tokens.access).await, Some(ada.uuid()));
}

#[tokio::test]
async fn letting_an_app_in_and_out_is_recorded_without_saying_which() {
    let app = TestApp::with_apps().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    connect(&app, &ada).await;
    let id = apps_of(&app, &ada).await[0]["id"].clone();
    let id = id.as_str().expect("an id");
    let gone = app.delete_as(&ada, &format!("{APPS}/{id}")).await;
    assert_eq!(gone.status, StatusCode::NO_CONTENT, "{gone:?}");

    let changes = app.get_as(&admin, "/api/v1/identity/changes").await;

    let items = changes.body["items"].as_array().expect("a page");
    let resource = format!("urn:bento::identity:connected-app/{id}");
    let records: Vec<(&str, &str)> = items
        .iter()
        .map(|change| {
            assert_eq!(change["actorKind"], "USER", "{change}");
            assert_eq!(change["actorId"], ada.id.as_str(), "{change}");
            assert_eq!(change["principalId"], ada.id.as_str(), "{change}");
            let text = |name: &str| change[name].as_str().unwrap_or_default();
            (text("action"), text("resource"))
        })
        .collect();
    assert_eq!(
        records,
        [
            ("identity:DisconnectApp", resource.as_str()),
            ("identity:ConnectApp", resource.as_str()),
        ]
    );
    assert!(!changes.body.to_string().contains("claude"), "{changes:?}");
}

/// Whatever is wrong, the page says so, and sends the browser nowhere: the
/// server gives it no address to go to.
#[tokio::test]
async fn a_request_that_is_not_right_is_refused_and_leads_nowhere() {
    // As often as the test does.
    let app = TestApp::with_apps_and_attempt_limits(|limits| {
        limits.sign_in.per_account = None;
    })
    .await;
    let ada = app.sign_up("ada@example.com").await;
    let unprocessable = StatusCode::UNPROCESSABLE_ENTITY;
    let invalid = "identity.invalid_app_request";

    for (change, status, code) in [
        (
            ("client_id", Some("https://evil.example/client")),
            StatusCode::FORBIDDEN,
            "identity.app_not_allowed",
        ),
        (
            ("client_id", Some("https://claude.ai/another")),
            unprocessable,
            "identity.unreadable_app",
        ),
        (("client_id", Some("claude")), unprocessable, invalid),
        (("client_id", None), unprocessable, invalid),
        (
            ("redirect_uri", Some("https://claude.ai/elsewhere")),
            unprocessable,
            invalid,
        ),
        (
            ("redirect_uri", Some("https://evil.example/callback")),
            unprocessable,
            invalid,
        ),
        (("redirect_uri", None), unprocessable, invalid),
        (("code_challenge", None), unprocessable, invalid),
        (("code_challenge_method", None), unprocessable, invalid),
        (
            ("code_challenge_method", Some("plain")),
            unprocessable,
            invalid,
        ),
        (("response_type", Some("token")), unprocessable, invalid),
        (("scope", Some("orders")), unprocessable, invalid),
        (
            ("resource", Some("https://api.example.com/elsewhere")),
            unprocessable,
            "identity.invalid_target",
        ),
        (("resource", None), unprocessable, invalid),
    ] {
        let request = request(&[change]);
        for refused in [
            asks(&app, &request).await,
            says_yes(&app, &request, "ada@example.com", PASSWORD).await,
        ] {
            assert_eq!(refused.status, status, "{change:?}: {refused:?}");
            assert_eq!(refused.body["code"], code, "{change:?}: {refused:?}");
            assert_eq!(
                refused.content_type.as_deref(),
                Some("application/problem+json")
            );
            assert!(!refused.headers.contains_key(header::LOCATION));
        }
    }
    // A parameter that comes twice could mean either.
    let twice = format!("{}&client_id=https%3A%2F%2Fevil.example", request(&[]));
    let refused = asks(&app, &twice).await;
    assert_eq!(refused.status, unprocessable, "{refused:?}");
    assert_eq!(refused.body["code"], "request.invalid_query");
    assert!(apps_of(&app, &ada).await.is_empty());
}

/// POSTs the page's answer from the address `ip`.
async fn says_yes_from(app: &TestApp, ip: &str, email: &str, typed: &str) -> TestResponse {
    let headers = [(HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned())];
    let person = json!({ "email": email, "password": typed }).to_string();
    let uri = format!("{AUTHORIZE}?{}", request(&[]));
    app.send_with(Method::POST, &uri, Some(person), &headers)
        .await
}

fn assert_too_many(refused: &TestResponse) {
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{refused:?}");
    assert_eq!(refused.body["code"], "identity.too_many_attempts");
    assert!(refused.headers.contains_key(header::RETRY_AFTER));
}

/// The page must not be a way around the limits on signing in: whoever
/// guesses there has no more guesses.
#[tokio::test]
async fn wrong_passwords_on_the_page_are_counted_with_those_of_signing_in() {
    // The defaults: 10 at one email in 15 minutes, from anywhere.
    let app = TestApp::with_apps().await;
    app.sign_up("ada@example.com").await;
    let guess = Uuid::now_v7().to_string();
    for n in 0..5 {
        let wrong = app.sign_in("ada@example.com", &guess).await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "{wrong:?}");
        let ip = format!("198.51.100.{n}");
        let wrong = says_yes_from(&app, &ip, "ada@example.com", &guess).await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "{wrong:?}");
    }

    let right = says_yes_from(&app, "203.0.113.7", "ada@example.com", PASSWORD).await;
    let signing_in = app.sign_in("ada@example.com", PASSWORD).await;

    assert_too_many(&right);
    assert_too_many(&signing_in);
}

/// Each look has the server read a document at an address that the request
/// names, so an address gets only so many.
#[tokio::test]
async fn an_address_that_opens_the_page_too_often_is_told_to_wait() {
    let app = TestApp::with_apps_and_attempt_limits(|limits| {
        limits.connect_app.per_address = Some(identity_domain::Limit {
            max: std::num::NonZeroU32::new(2).expect("not zero"),
            window: TimeDelta::minutes(15),
        });
    })
    .await;
    let from = async |ip: &str| {
        let headers = [(HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned())];
        let uri = format!("{AUTHORIZE}?{}", request(&[]));
        app.send_with(Method::GET, &uri, None, &headers).await
    };
    for _ in 0..2 {
        assert_eq!(from("203.0.113.7").await.status, StatusCode::OK);
    }

    assert_too_many(&from("203.0.113.7").await);

    assert_eq!(from("198.51.100.1").await.status, StatusCode::OK);
}

/// What an admin sets `identity:ConnectedApps` to, while the server runs.
async fn set_feature(app: &TestApp, admin: &TestUser, rollout: Value) {
    let uri = "/api/v1/features/identity:ConnectedApps";
    let set = app.put_json_as(admin, uri, rollout).await;
    assert_eq!(set.status, StatusCode::OK, "{set:?}");
}

#[tokio::test]
async fn an_admin_turns_connecting_apps_on_and_off_while_the_server_runs() {
    let app = TestApp::with_apps_off().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let everyone = json!({ "everyone": true });

    // The settings name the app's host, which alone lets nobody connect it.
    each_answers(&app, "feature.unavailable").await;

    set_feature(&app, &admin, everyone.clone()).await;
    let first = connect(&app, &ada).await;
    assert_eq!(caller(&app, &first.access).await, Some(ada.uuid()));

    set_feature(&app, &admin, json!({})).await;
    each_answers(&app, "feature.unavailable").await;
    assert_eq!(caller(&app, &first.access).await, None);
    let refused = refresh(&app, &first.refresh).await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{refused:?}");
    assert_eq!(
        refused.body["error"], "unsupported_grant_type",
        "not `invalid_grant`, which would have the app throw its token away"
    );
    assert_eq!(apps_of(&app, &ada).await.len(), 1, "still hers to end");

    set_feature(&app, &admin, everyone).await;
    assert_eq!(caller(&app, &first.access).await, Some(ada.uuid()));
    let next = Tokens::of(&refresh(&app, &first.refresh).await);
    assert_eq!(caller(&app, &next.access).await, Some(ada.uuid()));
}

#[tokio::test]
async fn connecting_apps_can_be_on_for_some_people_alone() {
    let app = TestApp::with_apps_off().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let bob = app.sign_up("bob@example.com").await;

    set_feature(&app, &admin, json!({ "users": [ada.id] })).await;

    // Whoever opens the page sees it: who they are, they say there.
    let page = app
        .send_raw(Method::GET, AUTHORIZE_PATH, Body::empty(), &[])
        .await;
    assert_eq!(page.status, StatusCode::OK);
    assert_eq!(app.get(METADATA_PATH).await.status, StatusCode::OK);
    assert_eq!(asks(&app, &request(&[])).await.status, StatusCode::OK);
    let refused = says_yes(&app, &request(&[]), "bob@example.com", PASSWORD).await;
    assert_eq!(refused.status, StatusCode::NOT_FOUND, "{refused:?}");
    assert_eq!(refused.body["code"], "feature.unavailable");
    assert!(apps_of(&app, &bob).await.is_empty());

    let tokens = connect(&app, &ada).await;
    assert_eq!(caller(&app, &tokens.access).await, Some(ada.uuid()));
}

/// Every address of the page and what leads to it, while the server lets
/// no app in, with the status and the code that each answers.
async fn each_answers(app: &TestApp, code: &str) {
    let authorize = format!("{AUTHORIZE}?{}", request(&[]));
    for (method, uri) in [
        (Method::GET, AUTHORIZE_PATH),
        (Method::GET, METADATA_PATH),
        (Method::GET, &authorize),
        (Method::POST, &authorize),
    ] {
        let body = (method == Method::POST)
            .then(|| json!({ "email": "ada@example.com", "password": PASSWORD }).to_string());
        let answer = app.send(method.clone(), uri, body, None).await;

        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{method} {uri}");
        assert_eq!(answer.body["code"], code, "{method} {uri}: {answer:?}");
        assert_eq!(
            answer.content_type.as_deref(),
            Some("application/problem+json")
        );
    }
}

#[tokio::test]
async fn a_server_that_lets_no_app_in_has_no_page_and_nothing_that_leads_to_it() {
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;

    each_answers(&app, "identity.connected_apps_off").await;

    for form in [
        format!(
            "grant_type=authorization_code&client_id={APP}&code=a&code_verifier={APP_VERIFIER}"
        ),
        format!("grant_type=refresh_token&client_id={APP}&refresh_token=a"),
    ] {
        let answer = token(&app, &form, None).await;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{answer:?}");
        assert_eq!(answer.body["error"], "unsupported_grant_type");
    }
    // The apps let in before would still be here to disconnect.
    assert!(apps_of(&app, &ada).await.is_empty());
}

#[tokio::test]
async fn behind_a_provider_people_sign_in_to_apps_there() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;
    let ada = TestUser::with_token("ada@example.com", provider.token("ada"));
    let managed = "identity.provider_managed";

    each_answers(&app, managed).await;

    let listed = app.get_as(&ada, APPS).await;
    let gone = app
        .delete_as(&ada, &format!("{APPS}/{}", Uuid::now_v7()))
        .await;
    for answer in [listed, gone] {
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{answer:?}");
        assert_eq!(answer.body["code"], managed);
    }
    for operation in [
        "{ connectedApps { nodes { id } } }",
        "mutation { disconnectApp(id: \"01a29dc2-0000-7000-8000-000000000000\") }",
    ] {
        let answer = app.graphql_as(&ada, operation, json!({})).await;
        let error = &answer["errors"][0]["extensions"];
        assert_eq!(error["reason"], managed, "{answer}");
    }
}

/// What an app reads to find the page: RFC 8414's fields, and those of the
/// two later standards that say how apps are known here.
#[tokio::test]
async fn the_metadata_leads_an_app_to_the_page_and_the_token_endpoint() {
    let app = TestApp::with_apps().await;

    let metadata = app.get(METADATA_PATH).await;

    assert_eq!(metadata.status, StatusCode::OK, "{metadata:?}");
    assert_eq!(metadata.content_type.as_deref(), Some("application/json"));
    assert_eq!(
        metadata.body,
        json!({
            "issuer": "https://api.example.com",
            "authorization_endpoint": "https://api.example.com/oauth/authorize",
            "token_endpoint": "https://api.example.com/api/v1/auth/token",
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": [
                "authorization_code",
                "refresh_token",
                "client_credentials",
            ],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": [
                "none",
                "client_secret_basic",
                "client_secret_post",
            ],
            "client_id_metadata_document_supported": true,
            "authorization_response_iss_parameter_supported": true,
        })
    );
}

#[tokio::test]
async fn the_page_is_one_fixed_page_that_runs_nothing_but_its_own() {
    let app = TestApp::with_apps().await;
    let html = async |uri: &str| app.send_raw(Method::GET, uri, Body::empty(), &[]).await;

    let response = html(&format!("{AUTHORIZE_PATH}?{}", request(&[]))).await;

    assert_eq!(response.status, StatusCode::OK);
    let headers = &response.headers;
    assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    // An app that opened it in a window of its own waits there for the
    // answer, which this header would cut off.
    assert!(!headers.contains_key("cross-origin-opener-policy"));
    // Whatever the query says, it is the same page, which holds none of it.
    let hostile = html(&format!("{AUTHORIZE_PATH}?client_id=%3Cscript%3Ealert(1)")).await;
    assert_eq!(hostile.body, response.body);
    let page = String::from_utf8(response.body).expect("an HTML page");

    // One script and one style, both in the page, and nothing that loads.
    let own = |name: &str| {
        let tags = tags(&page, name);
        assert_eq!(tags, [format!("<{name}>")], "without attributes");
        hashes(&page, name)
    };
    let (scripts, styles) = (own("script"), own("style"));
    assert_eq!(page.matches("src=").count(), 0, "{page}");
    let links = tags(&page, "link");
    assert_eq!(page.matches("href=").count(), links.len(), "{page}");
    for link in links {
        assert_eq!(attribute(link, "href"), Some("data:,"), "{link}");
    }
    // No attribute runs or styles anything either: the policy stops it, and
    // the page would not work as it reads.
    for attribute in [" style=\"", " onclick=\"", " onsubmit=\"", " onload=\""] {
        assert!(!page.contains(attribute), "{attribute}");
    }

    let policy = policy(headers);
    let sources = |directive: &str| -> BTreeSet<String> {
        let sources = policy.get(directive).into_iter().flatten();
        sources.map(|&source| source.to_owned()).collect()
    };
    assert_eq!(
        (sources("script-src"), sources("style-src")),
        (scripts, styles),
        "give POLICY, in modules/identity/api/src/page.rs, the hashes of the page's own \
         script and style"
    );
    for (directive, only) in [
        ("default-src", "'none'"),
        ("connect-src", "'self'"),
        ("img-src", "data:"),
        ("base-uri", "'none'"),
        ("form-action", "'none'"),
        ("frame-ancestors", "'none'"),
    ] {
        assert_eq!(sources(directive), BTreeSet::from([only.to_owned()]));
    }
    assert_eq!(policy.len(), 8, "{policy:?}");
}
