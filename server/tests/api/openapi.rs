//! The REST API's OpenAPI document (ADR 0078): committed as
//! `server/openapi.json`, served at `GET /api/openapi.json`, and checked
//! here against the routes and the bodies they answer.

use std::{collections::BTreeSet, path::Path};

use axum::http::{Method, StatusCode};
use framework::{InMemory, Modules, build_schema, openapi, openapi_json};
use identity_infrastructure::testing::FakeProvider;
use serde_json::Value;

use crate::support::TestApp;

async fn modules() -> Modules {
    let modules = server::program().in_memory(InMemory::default()).await;
    modules.expect("the modules start")
}

/// The document, as the code generates it.
async fn generated() -> String {
    openapi_json(&openapi(&modules().await))
}

fn snapshot_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("openapi.json")
}

/// The document, parsed. The tests read the generated one, which the
/// snapshot test holds equal to `server/openapi.json`, so that they never
/// read the file while `UPDATE_SNAPSHOTS` rewrites it.
pub async fn document() -> Value {
    serde_json::from_str(&generated().await).expect("the document is JSON")
}

/// The methods of a path item that are operations, as OpenAPI names them.
const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// Each operation of the document: its path, its method and the operation.
pub fn operations(document: &Value) -> Vec<(String, String, Value)> {
    let paths = document["paths"].as_object().expect("paths");
    let mut operations = Vec::new();
    for (path, item) in paths {
        for method in METHODS {
            if let Some(operation) = item.get(method) {
                operations.push((path.clone(), method.to_owned(), operation.clone()));
            }
        }
    }
    operations
}

/// Follows a `$ref` within the document, such as `#/components/schemas/OrderDto`.
fn resolve<'a>(document: &'a Value, value: &'a Value) -> &'a Value {
    match value.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let pointer = reference.strip_prefix('#').expect("a local reference");
            resolve(
                document,
                document
                    .pointer(pointer)
                    .unwrap_or_else(|| panic!("{reference} is in the document")),
            )
        }
        None => value,
    }
}

/// `server/openapi.json` is the REST contract, committed so that every
/// change to the REST API shows up in review. This test fails when the
/// code and the snapshot disagree.
#[tokio::test]
async fn openapi_document_matches_the_committed_snapshot() {
    let document = generated().await;
    let path = snapshot_path();

    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &document).expect("write openapi.json");
        return;
    }

    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == document,
        "server/openapi.json is out of date. If the REST change is intended, run\n\n    \
         UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi\n\nand commit the updated file."
    );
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
        generated().await,
        "the served document is the generated one"
    );
    if std::env::var_os("UPDATE_SNAPSHOTS").is_none() {
        let committed = std::fs::read_to_string(snapshot_path()).expect("server/openapi.json");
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
    let operations = operations(&document);
    assert!(!operations.is_empty());

    for (path, method, _) in operations {
        let uri = fill(&path);
        let method = Method::from_bytes(method.to_uppercase().as_bytes()).expect("a method");
        let response = app.send(method.clone(), &uri, None, None).await;

        let code = response.body["code"].as_str().unwrap_or_default();
        assert!(
            !(response.status == StatusCode::NOT_FOUND && code == "request.unknown_route"),
            "{method} {path} has no route: {:?}",
            response.body
        );
        assert_ne!(
            response.status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path} is not a method of its route: {:?}",
            response.body
        );
    }
}

/// A path with each parameter filled in: a UUID, which every parameter
/// takes, as a name or an id.
fn fill(path: &str) -> String {
    let mut filled = String::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        let end = rest[start..].find('}').expect("a closed parameter") + start;
        filled.push_str(&rest[..start]);
        filled.push_str("00000000-0000-0000-0000-000000000000");
        rest = &rest[end + 1..];
    }
    filled.push_str(rest);
    filled
}

/// Every operation has an id of its own, which clients name methods after.
#[tokio::test]
async fn each_operation_has_an_id_of_its_own() {
    let document = document().await;
    let mut ids = BTreeSet::new();
    for (path, method, operation) in operations(&document) {
        let id = operation["operationId"]
            .as_str()
            .unwrap_or_else(|| panic!("{method} {path} has no operationId"));
        assert!(ids.insert(id.to_owned()), "{id} names two operations");
        assert!(
            operation["summary"].as_str().is_some_and(|s| !s.is_empty()),
            "{method} {path} has no summary"
        );
    }
}

/// Every operation but the token endpoint's answers its errors as
/// problems, whose body the document gives.
#[tokio::test]
async fn every_other_operation_answers_errors_as_problems() {
    let document = document().await;

    for (path, method, operation) in operations(&document) {
        if path == "/api/v1/auth/token" {
            continue;
        }
        let default = resolve(&document, &operation["responses"]["default"]);
        let schema = resolve(
            &document,
            &default["content"]["application/problem+json"]["schema"],
        );
        let properties: BTreeSet<&str> = schema["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("{method} {path} has no problem: {default}"))
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            properties,
            BTreeSet::from(["type", "title", "status", "detail", "code"]),
            "{method} {path}"
        );
    }
}

/// A caller needs no token to be described: one is optional on every
/// operation, and policies decide what each caller may do.
#[tokio::test]
async fn a_token_is_optional_everywhere() {
    let document = document().await;

    // Anonymous, an access token, or one from the client credentials grant.
    assert_eq!(
        document["security"],
        serde_json::json!([{}, { "bearer": [] }, { "oauth2": [] }])
    );
    assert_eq!(
        document["components"]["securitySchemes"]["bearer"]["scheme"],
        "bearer"
    );
    for (path, method, operation) in operations(&document) {
        if let Some(security) = operation.get("security") {
            assert!(
                security
                    .as_array()
                    .is_some_and(|list| list.contains(&serde_json::json!({}))),
                "{method} {path} requires credentials: {security}"
            );
        }
    }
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
    let sdl = build_schema(&modules().await, false).sdl();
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

    assert!(paths.keys().all(|path| path.starts_with("/api/v1/")));
    assert_eq!(paths.len(), PATHS, "paths under /api/v1");
    assert_eq!(operations.len(), OPERATIONS, "operations under /api/v1");
}

/// How many paths and operations the REST API has, and how many of its
/// operations read a list a page at a time: change them with a route.
const PATHS: usize = 58;
const OPERATIONS: usize = 79;
const LISTS: usize = 10;

/// The body of `GET /api/v1/orders/{id}` has the properties of `OrderDto`,
/// `totalCents` included, which GraphQL reads through a resolver, and an
/// order that was never cancelled has a null `cancelledAt`.
#[tokio::test]
async fn an_order_is_the_order_that_the_openapi_document_describes() {
    let document = document().await;
    let schema = &document["components"]["schemas"]["OrderDto"];
    let get = &document["paths"]["/api/v1/orders/{id}"]["get"];
    assert_eq!(
        resolve(
            &document,
            &get["responses"]["200"]["content"]["application/json"]["schema"]
        ),
        schema
    );
    let app = TestApp::in_memory().await;
    let ada = app.sign_up("ada@example.com").await;
    let order = app.seed_order(&ada, 1250).await;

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
    for status in ["400", "401", "429", "500"] {
        assert_eq!(
            properties(&token["responses"][status]["content"]["application/json"]["schema"]),
            BTreeSet::from(["error", "error_description"].map(String::from)),
            "{status}"
        );
    }
    // What answers before OAuth does, or instead of it, answers as every
    // other route does: a problem.
    for status in ["404", "413", "503"] {
        let response = resolve(&document, &token["responses"][status]);
        assert!(
            response["content"].get("application/json").is_none(),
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
    let ada = app.sign_up("ada@example.com").await;
    let mut lists = Vec::new();
    for (path, method, operation) in operations(&document) {
        for parameter in operation["parameters"].as_array().into_iter().flatten() {
            if parameter["name"] != "limit" {
                continue;
            }
            lists.push(path.clone());
            let schema = &parameter["schema"];
            assert_eq!(parameter["in"], "query", "{method} {path}");
            assert_eq!(parameter["required"], false, "{method} {path}");
            assert_eq!(schema["type"], "integer", "{method} {path}: {schema}");
            assert_eq!(schema["minimum"], 1, "{method} {path}");
            assert_eq!(schema["maximum"], 100, "{method} {path}");
            assert_eq!(schema["default"], 20, "{method} {path}");

            let response = app.get_as(&ada, &format!("{}?limit=0", fill(&path))).await;
            assert_eq!(
                response.status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{method} {path}: {response:?}"
            );
            assert_eq!(
                response.body["code"], "page.invalid_limit",
                "{method} {path}"
            );
        }
    }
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
