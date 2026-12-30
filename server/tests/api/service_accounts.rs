//! Service accounts, end to end: a program exchanges a client secret for
//! an access token at the OAuth token endpoint, does what its roles, groups
//! and policies allow, and rotates its own secrets.

use access_application::Principal;
use axum::{
    body::Body,
    http::{HeaderName, Method, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use identity_infrastructure::testing::FakeProvider;
use kernel::Actor;
use serde_json::json;
use uuid::Uuid;

use crate::support::{CLIENT_IP_HEADER, TestApp, TestResponse, TestUser, names};

/// Posts `form` to the token endpoint, form-encoded.
pub(crate) async fn token(
    app: &TestApp,
    form: &str,
    authorization: Option<String>,
) -> TestResponse {
    let mut headers = vec![(
        header::CONTENT_TYPE,
        "application/x-www-form-urlencoded".to_owned(),
    )];
    headers.extend(authorization.map(|value| (header::AUTHORIZATION, value)));
    app.send_raw(
        Method::POST,
        "/api/v1/auth/token",
        Body::from(form.to_owned()),
        &headers,
    )
    .await
    .json()
}

/// HTTP Basic credentials, as an OAuth client sends its id and secret.
fn basic(client_id: &str, client_secret: &str) -> String {
    let credentials = STANDARD.encode(format!("{client_id}:{client_secret}"));
    format!("Basic {credentials}")
}

/// A service account that an admin created, with one client secret.
pub(crate) struct Account {
    pub(crate) id: String,
    secret_id: String,
    pub(crate) client_secret: String,
}

pub(crate) async fn create(app: &TestApp, admin: &TestUser, name: &str) -> Account {
    let created = app
        .post_as(
            admin,
            "/api/v1/service-accounts",
            json!({ "name": name, "description": "Sends the invoices." }),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{created:?}");
    let id = created.body["id"].as_str().expect("an id").to_owned();
    let secret = app
        .post_as(
            admin,
            &format!("/api/v1/service-accounts/{id}/secrets"),
            json!({}),
        )
        .await;
    assert_eq!(secret.status, StatusCode::CREATED, "{secret:?}");
    assert_eq!(secret.body["clientId"], id.as_str());
    Account {
        id,
        secret_id: secret.body["id"].as_str().expect("an id").to_owned(),
        client_secret: secret.body["clientSecret"]
            .as_str()
            .expect("the secret")
            .to_owned(),
    }
}

/// The service account `id`, with an access token bought with `secret`.
pub async fn signed_in(app: &TestApp, id: &str, secret: &str) -> TestUser {
    let response = token(
        app,
        "grant_type=client_credentials",
        Some(basic(id, secret)),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{response:?}");
    TestUser {
        id: id.to_owned(),
        email: String::new(),
        access_token: response.body["access_token"]
            .as_str()
            .expect("a token")
            .to_owned(),
        refresh_token: String::new(),
    }
}

#[tokio::test]
async fn an_address_that_asks_for_too_many_tokens_is_told_to_wait_in_oauth_form() {
    let app = TestApp::with_attempt_limits(|limits| {
        limits.client_credentials.per_address = Some(identity_domain::Limit {
            max: std::num::NonZeroU32::new(2).expect("not zero"),
            window: kernel::TimeDelta::minutes(15),
        });
    })
    .await;
    let admin = app.admin("admin@example.com").await;
    let account = create(&app, &admin, "billing-worker").await;
    let from = |ip: &str| {
        let headers = vec![
            (
                header::CONTENT_TYPE,
                "application/x-www-form-urlencoded".to_owned(),
            ),
            (
                header::AUTHORIZATION,
                basic(&account.id, &account.client_secret),
            ),
            (HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned()),
        ];
        let app = &app;
        async move {
            app.send_raw(
                Method::POST,
                "/api/v1/auth/token",
                Body::from("grant_type=client_credentials"),
                &headers,
            )
            .await
            .json()
        }
    };
    for _ in 0..2 {
        let bought = from("203.0.113.7").await;
        assert_eq!(bought.status, StatusCode::OK, "{bought:?}");
    }

    let refused = from("203.0.113.7").await;

    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS, "{refused:?}");
    assert_eq!(refused.headers[header::CACHE_CONTROL], "no-store");
    let wait: u64 = refused.headers[header::RETRY_AFTER]
        .to_str()
        .expect("text")
        .parse()
        .expect("seconds");
    assert!((1..=15 * 60).contains(&wait), "{wait}");
    assert_eq!(refused.body["error"], "temporarily_unavailable");
    assert!(refused.body["error_description"].is_string());
    assert!(refused.body.get("code").is_none(), "OAuth's form, not ours");
    let elsewhere = from("198.51.100.1").await;
    assert_eq!(
        elsewhere.status,
        StatusCode::OK,
        "the client id is not counted: {elsewhere:?}"
    );
}

#[tokio::test]
async fn a_service_account_does_what_its_roles_allow() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let ada = app.sign_up("ada@example.com").await;
    let account = create(&app, &admin, "billing-worker").await;

    let response = token(
        &app,
        "grant_type=client_credentials",
        Some(basic(&account.id, &account.client_secret)),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK, "{response:?}");
    assert_eq!(response.headers[header::CACHE_CONTROL], "no-store");
    // The Basic credentials were accepted: no challenge reports them.
    assert!(
        !response.headers.contains_key(header::WWW_AUTHENTICATE),
        "{response:?}"
    );
    assert_eq!(response.body["token_type"], "Bearer");
    assert_eq!(response.body["expires_in"], 900);
    let worker = signed_in(&app, &account.id, &account.client_secret).await;

    // It holds `service`, which only lets it see itself and rotate its
    // secrets.
    let own = app
        .get_as(&worker, &format!("/api/v1/service-accounts/{}", account.id))
        .await;
    assert_eq!(own.status, StatusCode::OK, "{own:?}");
    assert_eq!(own.body["name"], "billing-worker");
    assert_eq!(
        app.get_as(&worker, "/api/v1/users").await.status,
        StatusCode::FORBIDDEN
    );
    let features = app.get_as(&worker, "/api/v1/features/enabled").await;
    assert_eq!(features.status, StatusCode::OK, "{features:?}");

    let roles = format!("/api/v1/service-accounts/{}/roles", account.id);
    let given = app.put_as(&admin, &format!("{roles}/support")).await;
    assert_eq!(given.status, StatusCode::NO_CONTENT, "{given:?}");
    assert_eq!(
        app.get_as(&worker, "/api/v1/users").await.status,
        StatusCode::OK,
        "the role applies from its next request"
    );
    assert_eq!(names(&app.get_as(&admin, &roles).await.body), ["support"]);

    // What only a person does, it may not.
    let me = app.get_as(&worker, "/api/v1/users/me").await;
    assert_eq!(me.status, StatusCode::FORBIDDEN, "{me:?}");
    assert_eq!(me.body["code"], "authorization.denied");
    // A user is not a service account.
    let not_one = app
        .put_as(
            &admin,
            &format!("/api/v1/service-accounts/{}/roles/support", ada.id),
        )
        .await;
    assert_eq!(not_one.status, StatusCode::NOT_FOUND);
    assert_eq!(not_one.body["code"], "access.unknown_service_account");
}

#[tokio::test]
async fn a_service_account_rotates_its_own_secrets_and_no_one_elses() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let account = create(&app, &admin, "billing-worker").await;
    let other = create(&app, &admin, "crm-sync").await;
    let form = format!(
        "grant_type=client_credentials&client_id={}&client_secret={}",
        account.id, account.client_secret
    );
    assert_eq!(
        token(&app, &form, None).await.status,
        StatusCode::OK,
        "the credentials may be in the form too"
    );
    let worker = signed_in(&app, &account.id, &account.client_secret).await;
    let secrets = format!("/api/v1/service-accounts/{}/secrets", account.id);

    let listed = app.get_as(&worker, &secrets).await;
    assert_eq!(listed.status, StatusCode::OK, "{listed:?}");
    assert_eq!(listed.body.as_array().map(Vec::len), Some(1));
    assert!(listed.body[0]["lastUsedAt"].is_string(), "{listed:?}");
    assert_eq!(listed.body[0].get("clientSecret"), None);

    let next = app
        .post_as(&worker, &secrets, json!({ "expiresInDays": 30 }))
        .await;
    assert_eq!(next.status, StatusCode::CREATED, "{next:?}");
    assert_eq!(next.headers[header::CACHE_CONTROL], "no-store");
    let third = app.post_as(&worker, &secrets, json!({})).await;
    assert_eq!(third.status, StatusCode::CONFLICT);
    assert_eq!(third.body["code"], "identity.too_many_client_secrets");

    let next_secret = next.body["clientSecret"].as_str().expect("the secret");
    let bought_with_the_first = worker;
    let worker = signed_in(&app, &account.id, next_secret).await;
    let revoked = app
        .delete_as(&worker, &format!("{secrets}/{}", account.secret_id))
        .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{revoked:?}");
    let stopped = app.get_as(&bought_with_the_first, &secrets).await;
    assert_eq!(
        stopped.status,
        StatusCode::UNAUTHORIZED,
        "what the revoked secret bought stops at once"
    );
    assert_eq!(app.get_as(&worker, &secrets).await.status, StatusCode::OK);
    let refused = token(
        &app,
        "grant_type=client_credentials",
        Some(basic(&account.id, &account.client_secret)),
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.body["error"], "invalid_client");

    let others = format!("/api/v1/service-accounts/{}/secrets", other.id);
    for response in [
        app.get_as(&worker, &others).await,
        app.post_as(&worker, &others, json!({})).await,
        app.delete_as(&worker, &format!("{others}/{}", other.secret_id))
            .await,
        app.post_as(
            &worker,
            "/api/v1/service-accounts",
            json!({ "name": "mine" }),
        )
        .await,
    ] {
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{response:?}");
    }
}

/// Whatever policies say, only who the settings list may make service accounts
/// and their secrets (ADR 0183). A service account that rotates its own gives
/// nobody anything new.
#[tokio::test]
async fn a_service_account_rotates_its_own_secrets_where_the_settings_list_the_admins() {
    let app = TestApp::with_admins([]).await;
    let accounts = app.modules().identity.service_accounts();
    let accounts = accounts.expect("this server keeps the accounts");
    let made = async |name: &str| {
        let system = Actor::system();
        let account = accounts.create_service_account.execute(&system, name, "");
        let id = account.await.expect("a service account").id;
        let secret = accounts.create_client_secret.execute(&system, id, None);
        let secret = secret.await.expect("a client secret");
        Account {
            id: id.to_string(),
            secret_id: secret.secret.id.to_string(),
            client_secret: secret.value,
        }
    };
    let (account, other) = (made("billing-worker").await, made("crm-sync").await);
    let id = Uuid::parse_str(&account.id).expect("an id");
    let admin = app.modules().access.assign_role.clone();
    admin
        .execute(&Actor::system(), Principal::ServiceAccount(id), "admin")
        .await
        .expect("the role");
    let worker = signed_in(&app, &account.id, &account.client_secret).await;
    let secrets = |of: &Account| format!("/api/v1/service-accounts/{}/secrets", of.id);

    for response in [
        app.post_as(&worker, &secrets(&other), json!({})).await,
        app.delete_as(&worker, &format!("{}/{}", secrets(&other), other.secret_id))
            .await,
        app.post_as(
            &worker,
            "/api/v1/service-accounts",
            json!({ "name": "mine" }),
        )
        .await,
        app.delete_as(&worker, &format!("/api/v1/service-accounts/{}", account.id))
            .await,
    ] {
        assert_eq!(response.status, StatusCode::FORBIDDEN, "{response:?}");
    }

    let next = app.post_as(&worker, &secrets(&account), json!({})).await;
    assert_eq!(next.status, StatusCode::CREATED, "{next:?}");
    let next = next.body["clientSecret"].as_str().expect("the secret");
    let worker = signed_in(&app, &account.id, next).await;
    let old = format!("{}/{}", secrets(&account), account.secret_id);
    let revoked = app.delete_as(&worker, &old).await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{revoked:?}");
}

#[tokio::test]
async fn the_token_endpoint_answers_as_oauth_does() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let account = create(&app, &admin, "billing-worker").await;
    let good = || Some(basic(&account.id, &account.client_secret));

    for (form, authorization, status, error) in [
        (
            "grant_type=client_credentials",
            None,
            StatusCode::UNAUTHORIZED,
            "invalid_client",
        ),
        (
            "grant_type=password&username=ada&password=secret",
            good(),
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
        ),
        (
            "grant_type=client_credentials&scope=orders",
            good(),
            StatusCode::BAD_REQUEST,
            "invalid_scope",
        ),
        (
            "grant_type=client_credentials",
            Some(basic(&account.id, "not the secret")),
            StatusCode::UNAUTHORIZED,
            "invalid_client",
        ),
        (
            "grant_type=client_credentials",
            Some(basic(&Uuid::now_v7().to_string(), &account.client_secret)),
            StatusCode::UNAUTHORIZED,
            "invalid_client",
        ),
        (
            "grant_type=client_credentials",
            Some("Bearer not-a-token".to_owned()),
            StatusCode::UNAUTHORIZED,
            "invalid_client",
        ),
    ] {
        let response = token(&app, form, authorization).await;
        assert_eq!(response.status, status, "{form}: {response:?}");
        assert_eq!(response.body["error"], error, "{form}");
        assert!(response.body["error_description"].is_string());
        assert_eq!(response.headers[header::CACHE_CONTROL], "no-store");
        if status == StatusCode::UNAUTHORIZED {
            assert_eq!(
                response.headers[header::WWW_AUTHENTICATE],
                r#"Basic realm="bento""#,
                "{form}"
            );
        }
    }
    let json = app
        .post(
            "/api/v1/auth/token",
            json!({ "grant_type": "client_credentials" }),
        )
        .await;
    assert_eq!(json.status, StatusCode::BAD_REQUEST);
    assert_eq!(json.body["error"], "invalid_request");
}

#[tokio::test]
async fn a_deleted_service_account_loses_its_secrets_and_grants() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let account = create(&app, &admin, "billing-worker").await;
    let uri = format!("/api/v1/service-accounts/{}", account.id);
    assert_eq!(
        app.put_as(&admin, &format!("{uri}/roles/support"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let group = app
        .put_json_as(&admin, "/api/v1/groups/robots", json!({}))
        .await;
    assert_eq!(group.status, StatusCode::OK, "{group:?}");
    let member = format!("/api/v1/groups/robots/members/{}", account.id);
    assert_eq!(
        app.put_as(&admin, &member).await.status,
        StatusCode::NO_CONTENT
    );
    let worker = signed_in(&app, &account.id, &account.client_secret).await;

    let deleted = app.delete_as(&admin, &uri).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{deleted:?}");

    let refused = token(
        &app,
        "grant_type=client_credentials",
        Some(basic(&account.id, &account.client_secret)),
    )
    .await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    let gone = app.get_as(&admin, &uri).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    assert_eq!(gone.body["code"], "identity.unknown_service_account");
    let members = app.get_as(&admin, "/api/v1/groups/robots/members").await;
    assert_eq!(members.body["items"], json!([]));
    let stopped = app.get_as(&worker, &uri).await;
    assert_eq!(
        stopped.status,
        StatusCode::UNAUTHORIZED,
        "its access token stops at once"
    );
    assert_eq!(
        stopped.headers[header::WWW_AUTHENTICATE],
        r#"Bearer error="invalid_token""#
    );
}

#[tokio::test]
async fn service_accounts_are_managed_over_graphql_too() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;

    let created = app
        .graphql_as(
            &admin,
            r#"mutation {
                createServiceAccount(input: { name: "billing-worker", description: "Sends the invoices." }) {
                    id name description
                }
            }"#,
            json!({}),
        )
        .await;
    assert!(created.get("errors").is_none(), "{created}");
    let id = created["data"]["createServiceAccount"]["id"].clone();
    let response = app
        .graphql_response_as(
            &admin,
            r#"mutation($id: UUID!) {
                createClientSecret(serviceAccountId: $id, input: { expiresInDays: 30 }) {
                    id clientId clientSecret
                }
                assignServiceAccountRole(serviceAccountId: $id, role: "support")
                attachServiceAccountPolicy(serviceAccountId: $id, policy: "IdentityReadOnlyAccess")
            }"#,
            json!({ "id": id }),
        )
        .await;
    // It carries a client secret: no cache may keep it, as over REST.
    assert_eq!(response.headers[header::CACHE_CONTROL], "no-store");
    let written = response.body;
    assert!(written.get("errors").is_none(), "{written}");
    let secret = &written["data"]["createClientSecret"];
    assert_eq!(secret["clientId"], id);
    let client_secret = secret["clientSecret"].as_str().expect("the secret");
    let worker = signed_in(&app, id.as_str().expect("an id"), client_secret).await;

    let read = app
        .graphql_as(
            &worker,
            r#"query($id: UUID!) {
                serviceAccounts(first: 10) { edges { node { name } } }
                serviceAccount(id: $id) { name }
                clientSecrets(serviceAccountId: $id) { id lastUsedAt }
            }"#,
            json!({ "id": id }),
        )
        .await;
    assert!(read.get("errors").is_none(), "{read}");
    assert_eq!(
        read["data"]["serviceAccounts"]["edges"][0]["node"]["name"], "billing-worker",
        "IdentityReadOnlyAccess, attached to it, lets it list them"
    );
    assert_eq!(read["data"]["serviceAccount"]["name"], "billing-worker");
    assert!(read["data"]["clientSecrets"][0]["lastUsedAt"].is_string());
    let held = app
        .graphql_as(
            &admin,
            r#"query($id: UUID!) {
                serviceAccountRoles(serviceAccountId: $id) { name }
                serviceAccountPolicies(serviceAccountId: $id) { name }
            }"#,
            json!({ "id": id }),
        )
        .await;
    assert_eq!(
        held["data"],
        json!({
            "serviceAccountRoles": [{ "name": "support" }],
            "serviceAccountPolicies": [{ "name": "IdentityReadOnlyAccess" }]
        })
    );

    let removed = app
        .graphql_as(
            &admin,
            r#"mutation($id: UUID!, $secret: UUID!) {
                revokeClientSecret(serviceAccountId: $id, secretId: $secret)
                deleteServiceAccount(id: $id)
            }"#,
            json!({ "id": id, "secret": secret["id"] }),
        )
        .await;
    assert!(removed.get("errors").is_none(), "{removed}");
    let gone = app
        .graphql_as(
            &admin,
            r#"query($id: UUID!) { serviceAccount(id: $id) { name } }"#,
            json!({ "id": id }),
        )
        .await;
    assert_eq!(gone["data"]["serviceAccount"], json!(null));
}

#[tokio::test]
async fn listing_service_accounts_needs_the_right_to_read_them() {
    let app = TestApp::in_memory().await;
    let admin = app.admin("admin@example.com").await;
    let callers = app
        .list_callers(
            &admin,
            "identity:ListServiceAccounts",
            "identity:GetServiceAccount",
        )
        .await;
    let (uri, query) = (
        "/api/v1/service-accounts",
        "{ serviceAccounts { nodes { name } } }",
    );
    let (empty, none) = app.list_as(&callers.listing, uri, query).await;
    assert_eq!(empty.status, StatusCode::OK, "nothing to read: {empty:?}");
    assert_eq!(empty.body["items"], json!([]));
    assert_eq!(
        none["data"]["serviceAccounts"]["nodes"],
        json!([]),
        "{none}"
    );

    create(&app, &admin, "billing-worker").await;

    let (rest, graphql) = app.list_as(&callers.reading, uri, query).await;
    assert_eq!(rest.status, StatusCode::OK, "{rest:?}");
    assert_eq!(names(&rest.body["items"]), ["billing-worker"]);
    assert!(graphql.get("errors").is_none(), "{graphql}");
    assert_eq!(
        names(&graphql["data"]["serviceAccounts"]["nodes"]),
        ["billing-worker"]
    );
    for (caller, why) in [
        (&callers.listing, "no policy allows it"),
        (&callers.denied_reading, "a policy denies it"),
    ] {
        let (rest, graphql) = app.list_as(caller, uri, query).await;
        let refusal = format!(
            "you may not perform identity:GetServiceAccount on \
             urn:bento::identity:service-account/*: {why}"
        );
        assert_eq!(
            rest.status,
            StatusCode::FORBIDDEN,
            "{}: {rest:?}",
            caller.email
        );
        assert_eq!(rest.body["code"], "authorization.denied");
        assert_eq!(rest.body["detail"], refusal, "it names no service account");
        assert_eq!(
            graphql["errors"][0]["extensions"]["code"], "FORBIDDEN",
            "{}: {graphql}",
            caller.email
        );
        assert_eq!(graphql["errors"][0]["message"], refusal);
    }
}

#[tokio::test]
async fn behind_an_identity_provider_there_are_no_service_accounts() {
    let provider = FakeProvider::start().await;
    let app = TestApp::with_provider(&provider).await;

    for response in [
        token(
            &app,
            "grant_type=client_credentials&client_id=a&client_secret=b",
            None,
        )
        .await,
        app.get("/api/v1/service-accounts").await,
        app.get("/api/v1/identity/changes").await,
    ] {
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{response:?}");
        assert_eq!(response.body["code"], "identity.provider_managed");
    }
}
