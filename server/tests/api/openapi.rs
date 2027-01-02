//! The REST API's OpenAPI document (ADR 0078): committed as
//! `server/openapi.json`, served at `GET /api/openapi.json`, and checked
//! here against the routes and the bodies they answer.

use std::{collections::BTreeSet, path::Path};

use axum::http::{Method, StatusCode};
use framework::{InMemory, build_schema};
use identity_infrastructure::testing::FakeProvider;
use serde_json::Value;
use testing::openapi::{self, generated, resolve};

pub use testing::openapi::operations;

use crate::support::TestApp;

/// The document of this program, parsed.
pub async fn document() -> Value {
    openapi::document(&server::program()).await
}

/// `server/openapi.json` is the REST contract, committed so that every
/// change to the REST API shows up in review. This test fails when the
/// code and the snapshot disagree.
#[tokio::test]
async fn openapi_document_matches_the_committed_snapshot() {
    openapi::check_snapshot(&server::program(), env!("CARGO_MANIFEST_DIR")).await;
}

/// A deployment that does not set `APP_OPENAPI` serves no document, as it
/// answers no introspection: the path is one that no route has.
#[tokio::test]
async fn a_deployment_that_does_not_turn_it_on_serves_no_openapi_document() {
    let app = TestApp::in_memory().await;

    let response = app.get("/api/openapi.json").await;

    assert_eq!(response.status, StatusCode::NOT_FOUND, "{response:?}");
    assert_eq!(response.body["code"], "request.unknown_route");
}

/// With `APP_OPENAPI=true`, anyone may read the document, as anyone may
/// read GraphQL's schema with introspection on: it describes the routes,
/// and grants nothing.
#[tokio::test]
async fn the_openapi_document_is_served_to_anyone_once_turned_on() {
    let app = TestApp::with_openapi().await;

    let response = app
        .send_raw(Method::GET, "/api/openapi.json", Default::default(), &[])
        .await;

    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.headers["content-type"], "application/json",
        "{:?}",
        response.headers
    );
    let body = String::from_utf8(response.body).expect("UTF-8");
    assert_eq!(
        body,
        generated(&server::program()).await,
        "the served document is the generated one"
    );
    if std::env::var_os("UPDATE_SNAPSHOTS").is_none() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("openapi.json");
        let committed = std::fs::read_to_string(path).expect("server/openapi.json");
        assert_eq!(
            body, committed,
            "the served document is server/openapi.json"
        );
    }
}

/// Every operation of the document is a route: sent with its method, and
/// its path with each parameter filled in, it never meets the router's
/// fallbacks.
#[tokio::test]
async fn every_operation_in_the_openapi_document_is_a_route() {
    let document = document().await;
    assert_eq!(document["openapi"], "3.1.0");
    let app = TestApp::in_memory().await;

    openapi::check_routes(&app, &document).await;
}

/// Every operation has an id of its own, which clients name methods after.
#[tokio::test]
async fn each_operation_has_an_id_of_its_own() {
    openapi::check_names(&document().await);
}

/// Every operation but the token endpoint's answers its errors as
/// problems, whose body the document gives.
#[tokio::test]
async fn every_other_operation_answers_errors_as_problems() {
    openapi::check_errors(&document().await);
}

/// A caller needs no token to be described: one is optional on every
/// operation, and policies decide what each caller may do.
#[tokio::test]
async fn a_token_is_optional_everywhere() {
    openapi::check_security(&document().await);
}

/// The GraphQL schema does not change with the REST document: the wire
/// types' derives and doc comments leave `server/schema.graphql` as it is.
#[tokio::test]
async fn the_openapi_document_leaves_the_graphql_schema_as_it_was() {
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        // `schema::graphql_schema_matches_the_committed_snapshot` may be
        // rewriting the file.
        return;
    }
    let modules = server::program().in_memory(InMemory::default()).await;
    let sdl = build_schema(&modules.expect("the modules start"), false).sdl();
    let committed =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("schema.graphql"))
            .expect("server/schema.graphql");

    assert!(committed == sdl, "server/schema.graphql changed");
}

/// No viewer of the document is built in: the lockfile holds none.
#[test]
fn no_openapi_viewer_is_built_in() {
    let lockfile =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../Cargo.lock"))
            .expect("Cargo.lock");

    for viewer in [
        "utoipa-swagger-ui",
        "utoipa-redoc",
        "utoipa-rapidoc",
        "utoipa-scalar",
    ] {
        assert!(
            !lockfile.contains(&format!("name = \"{viewer}\"")),
            "Cargo.lock holds {viewer}"
        );
    }
}

/// Users and service accounts each have their own paths for the roles,
/// groups and policies they hold, though one handler serves both.
#[tokio::test]
async fn principals_of_both_kinds_have_their_own_openapi_paths() {
    let document = document().await;
    let paths = document["paths"].as_object().expect("paths");

    for prefix in ["/api/v1/users/{id}", "/api/v1/service-accounts/{id}"] {
        for suffix in [
            "/roles",
            "/roles/{role}",
            "/groups",
            "/policies",
            "/policies/{policy}",
        ] {
            assert!(
                paths.contains_key(&format!("{prefix}{suffix}")),
                "{prefix}{suffix}"
            );
        }
    }
}

/// The paths and operations under `/api/v1`, counted, so that a route that
/// disappears from the document shows up here as well as in its diff.
#[tokio::test]
async fn the_openapi_document_has_every_path_and_operation() {
    let document = document().await;
    let paths = document["paths"].as_object().expect("paths");
    let operations = operations(&document);

    openapi::check_versions(&document);
    assert_eq!(paths.len(), PATHS, "paths under /api/v1");
    assert_eq!(operations.len(), OPERATIONS, "operations under /api/v1");
}

/// How many paths and operations the REST API has, and how many of its
/// operations read a list a page at a time: change them with a route.
const PATHS: usize = 58;
const OPERATIONS: usize = 79;
const LISTS: usize = 10;

/// The token endpoint speaks OAuth: a form, Basic credentials, OAuth's
/// response and errors, and the client credentials scheme it serves.
#[tokio::test]
async fn the_openapi_document_describes_the_token_endpoint_as_oauth() {
    let document = document().await;
    let token = &document["paths"][identity_api::TOKEN_PATH]["post"];
    let properties = |schema: &Value| -> BTreeSet<String> {
        resolve(&document, schema)["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("an object: {schema}"))
            .keys()
            .cloned()
            .collect()
    };

    let form = &token["requestBody"]["content"]["application/x-www-form-urlencoded"]["schema"];
    assert_eq!(
        properties(form),
        BTreeSet::from(
            [
                "grant_type",
                "client_id",
                "client_secret",
                "code",
                "code_verifier",
                "redirect_uri",
                "refresh_token",
                "resource",
                "scope",
            ]
            .map(String::from)
        )
    );
    // Every grant names its type: a form without it is refused, so a
    // client generated from the document always sends it.
    let form = resolve(&document, form);
    assert_eq!(form["required"], serde_json::json!(["grant_type"]));
    assert_eq!(form["properties"]["grant_type"]["type"], "string");
    assert_eq!(
        properties(&token["responses"]["200"]["content"]["application/json"]["schema"]),
        BTreeSet::from(
            ["access_token", "token_type", "expires_in", "refresh_token"].map(String::from)
        )
    );
    // Only an app gets one, so a service account's client cannot rely on it.
    let answer = &document["components"]["schemas"]["TokenResponse"];
    assert_eq!(
        answer["required"],
        serde_json::json!(["access_token", "token_type", "expires_in"])
    );
    for status in ["400", "401", "429", "500", "503"] {
        assert_eq!(
            properties(&token["responses"][status]["content"]["application/json"]["schema"]),
            BTreeSet::from(["error", "error_description"].map(String::from)),
            "{status}"
        );
    }
    // What answers before OAuth does, or instead of it, answers as every
    // other route does: a problem. A server that is too busy may find that
    // out before or after.
    for (status, oauth_too) in [("404", false), ("413", false), ("503", true)] {
        let response = resolve(&document, &token["responses"][status]);
        assert_eq!(
            response["content"].get("application/json").is_some(),
            oauth_too,
            "{status}: {response}"
        );
        assert_eq!(
            properties(&response["content"]["application/problem+json"]["schema"]),
            BTreeSet::from(["type", "title", "status", "detail", "code"].map(String::from)),
            "{status}"
        );
    }
    assert!(token["responses"].get("default").is_none());
    assert_eq!(token["security"], serde_json::json!([{}, { "basic": [] }]));
    let schemes = &document["components"]["securitySchemes"];
    assert_eq!(schemes["basic"]["scheme"], "basic");
    assert_eq!(
        schemes["oauth2"]["flows"]["clientCredentials"]["tokenUrl"],
        identity_api::TOKEN_PATH
    );
}

/// Each error that the token endpoint answers a malformed or
/// unauthenticated request with is named where the document describes its
/// status, and among the codes of OAuth's error body: a client generated
/// from the document learns that a `scope` is refused, not ignored.
#[tokio::test]
async fn the_openapi_document_names_each_error_of_the_token_endpoint() {
    let document = document().await;
    let token = &document["paths"][identity_api::TOKEN_PATH]["post"];
    let codes =
        document["components"]["schemas"]["TokenError"]["properties"]["error"]["description"]
            .as_str()
            .expect("the codes of OAuth's error body");
    let app = TestApp::with_apps().await;

    for form in [
        "",
        "grant_type=password&username=ada&password=hunter2",
        "grant_type=client_credentials&scope=orders",
        "grant_type=client_credentials",
        "grant_type=client_credentials&client_id=a&client_secret=secret&resource=orders",
        "grant_type=refresh_token&client_id=https%3A%2F%2Fclaude.ai%2Fclient&refresh_token=token",
        "grant_type=refresh_token&client_id=https%3A%2F%2Fevil.example%2F&refresh_token=token",
    ] {
        let response = app
            .send_raw(
                Method::POST,
                identity_api::TOKEN_PATH,
                form.to_owned().into(),
                &[(
                    axum::http::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded".to_owned(),
                )],
            )
            .await
            .json();
        let error = response.body["error"].as_str().expect("OAuth's error");
        let described = token["responses"][response.status.as_str()]["description"]
            .as_str()
            .unwrap_or_else(|| panic!("{form:?}: no {} in the document", response.status));

        assert!(
            described.contains(&format!("`{error}`")),
            "{form:?} answers {} `{error}`, which its description does not name: {described}",
            response.status
        );
        assert!(
            codes.contains(&format!("`{error}`")),
            "{form:?}: `{error}` is not among the codes of the error body: {codes}"
        );
    }
    let scope =
        document["components"]["schemas"]["TokenForm"]["properties"]["scope"]["description"]
            .as_str()
            .expect("scope's description");
    assert!(scope.contains("`invalid_scope`"), "{scope}");
}

/// What the token endpoint answers as a problem rather than in OAuth's
/// form, the document describes as a problem: a body over the limit, 413,
/// and, behind an identity provider, which keeps no service accounts, 404.
/// A form without `grant_type`, which the document requires, still gets
/// OAuth's `invalid_request`.
#[tokio::test]
async fn the_token_endpoints_problems_are_those_the_openapi_document_describes() {
    let document = document().await;
    let token = &document["paths"][identity_api::TOKEN_PATH]["post"];
    let form = |body: String| -> (axum::body::Body, Vec<_>) {
        (
            body.into(),
            vec![(
                axum::http::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded".to_owned(),
            )],
        )
    };
    let app = TestApp::in_memory().await;
    let provider = FakeProvider::start().await;
    let behind_a_provider = TestApp::with_provider(&provider).await;
    let too_large = format!(
        "grant_type=client_credentials&client_id={}",
        "a".repeat(64 * 1024)
    );

    for (app, body, status, code) in [
        (
            &app,
            too_large,
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
        ),
        (
            &behind_a_provider,
            "grant_type=client_credentials".to_owned(),
            StatusCode::NOT_FOUND,
            "identity.provider_managed",
        ),
    ] {
        let (body, headers) = form(body);
        let response = app
            .send_raw(Method::POST, identity_api::TOKEN_PATH, body, &headers)
            .await
            .json();

        assert_eq!(response.status, status, "{response:?}");
        assert_eq!(
            response.content_type.as_deref(),
            Some("application/problem+json")
        );
        assert_eq!(response.body["code"], code);
        let described = resolve(&document, &token["responses"][status.as_str()]);
        assert!(
            described["content"]["application/problem+json"].is_object(),
            "{status} is not described as a problem: {described}"
        );
    }

    let (body, headers) = form(String::new());
    let response = app
        .send_raw(Method::POST, identity_api::TOKEN_PATH, body, &headers)
        .await
        .json();
    assert_eq!(response.status, StatusCode::BAD_REQUEST, "{response:?}");
    assert_eq!(response.body["error"], "invalid_request");
}

/// Giving and taking a role are authorized on the role,
/// `urn:bento::access:role/<role>`, for a user and a service account
/// alike, as `AssignRole` and `RevokeRole` ask: the document says so, and
/// names no principal as their resource.
#[tokio::test]
async fn giving_and_taking_a_role_are_described_on_the_role() {
    let document = document().await;

    for prefix in ["/api/v1/users/{id}", "/api/v1/service-accounts/{id}"] {
        for method in ["put", "delete"] {
            let path = format!("{prefix}/roles/{{role}}");
            let description = document["paths"][&path][method]["description"]
                .as_str()
                .unwrap_or_else(|| panic!("{method} {path} has no description"));
            assert!(
                description.contains("`urn:bento::access:role/<role>`"),
                "{method} {path}: {description}"
            );
            assert!(
                !description.contains("service-account/<id>") && !description.contains("user/<id>"),
                "{method} {path}: {description}"
            );
        }
    }
}

/// Every list's `limit` is a number from 1 to 100, and a number out of
/// range is still refused as it was, `GET /api/v1/orders?limit=0` among
/// them.
#[tokio::test]
async fn every_limit_in_the_openapi_document_is_from_1_to_100() {
    let document = document().await;
    let app = TestApp::in_memory().await;

    let lists = openapi::check_limits(&app, &document).await;

    assert_eq!(
        lists.len(),
        LISTS,
        "the lists that are read a page at a time"
    );
    assert!(
        lists.iter().any(|path| path == "/api/v1/orders"),
        "{lists:?}"
    );
}
