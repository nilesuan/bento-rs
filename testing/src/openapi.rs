//! The REST API's OpenAPI document, committed as `server/openapi.json`, and
//! the rules that every route of a program follows. [`check_rules`] checks
//! them all; each also has a function of its own.

use std::{collections::BTreeSet, path::Path};

use axum::{
    body::Body,
    http::{HeaderName, Method, StatusCode, header},
};
use framework::{Program, openapi, openapi_json};
use serde_json::{Value, json};
use url::form_urlencoded;
use uuid::Uuid;

use crate::{TestApp, app::modules, bearer, snapshots};

/// The path of OAuth's token endpoint, whose errors are OAuth's own.
const TOKEN_ENDPOINT: &str = "/api/v1/auth/token";

/// The document, as the code generates it.
pub async fn generated(program: &Program) -> String {
    openapi_json(&openapi(&modules(program).await))
}

/// The document, parsed: the generated one, which [`check_snapshot`] holds
/// equal to `server/openapi.json`, so that a test never reads the file while
/// `UPDATE_SNAPSHOTS` rewrites it.
pub async fn document(program: &Program) -> Value {
    serde_json::from_str(&generated(program).await).expect("the document is JSON")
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

/// Follows a `$ref` within the document, such as
/// `#/components/schemas/OrderDto`.
pub fn resolve<'a>(document: &'a Value, value: &'a Value) -> &'a Value {
    match value.get("$ref").and_then(Value::as_str) {
        Some(reference) => {
            let pointer = reference.strip_prefix('#').expect("a local reference");
            resolve(
                document,
                document
                    .pointer(pointer)
                    .unwrap_or_else(|| panic!("{reference} is not in the document")),
            )
        }
        None => value,
    }
}

/// Fails unless `openapi.json` in `folder`, which is the `server` crate's
/// own (`env!("CARGO_MANIFEST_DIR")`), is the REST API of `program`: the
/// contract that clients rely on, so a change to it is one that a review
/// sees. With `UPDATE_SNAPSHOTS` set it writes the file instead, and so it
/// does where there is none yet, but not in CI.
pub async fn check_snapshot(program: &Program, folder: impl AsRef<Path>) {
    snapshots::check(
        &folder.as_ref().join("openapi.json"),
        &generated(program).await,
        "server/openapi.json is out of date. If the REST change is intended, run\n\n    \
         UPDATE_SNAPSHOTS=1 cargo test -p server --test api openapi\n\nand commit the updated file.",
    );
}

/// Fails unless the whole REST API of `program` follows the rules below,
/// which clients made from its document rely on.
pub async fn check_rules(program: &Program) {
    let document = document(program).await;
    let app = TestApp::of(program).await;

    check_versions(&document);
    check_names(&document);
    check_errors(&document);
    check_security(&document);
    check_routes(&app, &document).await;
    check_limits(&app, &document).await;
}

/// Every path is under `/api/v1/`, so that a second version of the API can
/// stand beside the first.
pub fn check_versions(document: &Value) {
    let paths = document["paths"].as_object().expect("paths");
    for path in paths.keys() {
        assert!(path.starts_with("/api/v1/"), "{path} is not under /api/v1/");
    }
}

/// Every operation has an id of its own, which clients name methods after,
/// and a summary.
pub fn check_names(document: &Value) {
    let mut ids = BTreeSet::new();
    for (path, method, operation) in operations(document) {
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

/// Every operation but the token endpoint's answers its errors as problems,
/// whose body the document gives.
pub fn check_errors(document: &Value) {
    for (path, method, operation) in operations(document) {
        if path == TOKEN_ENDPOINT {
            continue;
        }
        let default = resolve(document, &operation["responses"]["default"]);
        let schema = resolve(
            document,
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
pub fn check_security(document: &Value) {
    // Anonymous, an access token, or one from the client credentials grant.
    assert_eq!(
        document["security"],
        json!([{}, { "bearer": [] }, { "oauth2": [] }])
    );
    assert_eq!(
        document["components"]["securitySchemes"]["bearer"]["scheme"],
        "bearer"
    );
    for (path, method, operation) in operations(document) {
        if let Some(security) = operation.get("security") {
            assert!(
                security
                    .as_array()
                    .is_some_and(|list| list.contains(&json!({}))),
                "{method} {path} requires credentials: {security}"
            );
        }
    }
}

/// Every operation is a route of `app`: sent with its method, and each
/// parameter that it requires, it never meets the router's fallbacks.
pub async fn check_routes(app: &TestApp, document: &Value) {
    let operations = operations(document);
    assert!(!operations.is_empty());

    for (path, method, operation) in operations {
        let Asked { uri, headers } = ask(document, &path, &operation, &[]);
        let method = Method::from_bytes(method.to_uppercase().as_bytes()).expect("a method");
        let answer = app
            .send_raw(method.clone(), &uri, Body::empty(), &headers)
            .await;

        let response = answer.json_or_null();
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

/// What a request to an operation holds, but for its body.
struct Asked {
    uri: String,
    headers: Vec<(HeaderName, String)>,
}

/// A request to `operation`, at `path`, with a value for each parameter that
/// it requires, wherever that goes, and `query`.
fn ask(document: &Value, path: &str, operation: &Value, query: &[(&str, &str)]) -> Asked {
    let parameters: Vec<&Value> = operation["parameters"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|parameter| resolve(document, parameter))
        .collect();
    let mut uri = String::new();
    let mut rest = path;
    while let Some(start) = rest.find('{') {
        let end = rest[start..].find('}').expect("a closed parameter") + start;
        let name = &rest[start + 1..end];
        let described = parameters
            .iter()
            .find(|parameter| parameter["in"] == "path" && parameter["name"] == name);
        let value = value_for(document, described.unwrap_or(&&Value::Null));
        uri.push_str(&rest[..start]);
        uri.push_str(&encoded(&value));
        rest = &rest[end + 1..];
    }
    uri.push_str(rest);

    let required = |place: &str| -> Vec<(&str, String)> {
        parameters
            .iter()
            .filter(|parameter| parameter["in"] == place && parameter["required"] == true)
            .map(|parameter| {
                let name = parameter["name"].as_str().expect("a parameter's name");
                (name, value_for(document, parameter))
            })
            .collect()
    };
    let given = query.iter().map(|&(name, value)| (name, value.to_owned()));
    let query: Vec<String> = required("query")
        .into_iter()
        .chain(given)
        .map(|(name, value)| format!("{}={}", encoded(name), encoded(&value)))
        .collect();
    if !query.is_empty() {
        uri.push('?');
        uri.push_str(&query.join("&"));
    }

    let mut headers: Vec<(HeaderName, String)> = required("header")
        .into_iter()
        .map(|(name, value)| (name.parse().expect("a header's name"), value))
        .collect();
    let cookies: Vec<String> = required("cookie")
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect();
    if !cookies.is_empty() {
        headers.push((header::COOKIE, cookies.join("; ")));
    }
    Asked { uri, headers }
}

/// A value that `parameter` takes: its example, if the document gives one, or
/// else one that its schema allows.
fn value_for(document: &Value, parameter: &Value) -> String {
    let schema = resolve(document, &parameter["schema"]);
    let given = [
        &parameter["example"],
        &schema["example"],
        &schema["examples"][0],
        &schema["const"],
        &schema["enum"][0],
        &schema["default"],
    ];
    if let Some(value) = given.into_iter().find(|value| !value.is_null()) {
        return value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned);
    }

    // In OpenAPI 3.1 a schema may have several types, such as one with `null`.
    let is = |kind: &str| {
        let kinds = &schema["type"];
        *kinds == kind
            || kinds
                .as_array()
                .is_some_and(|kinds| kinds.contains(&json!(kind)))
    };
    if is("integer") || is("number") {
        let least = schema["minimum"].as_number();
        return least.map_or_else(|| "1".to_owned(), ToString::to_string);
    }
    if is("boolean") {
        return "true".to_owned();
    }
    match schema["format"].as_str() {
        Some("date") => "2026-01-31".to_owned(),
        Some("date-time") => "2026-01-31T12:00:00Z".to_owned(),
        // A UUID, which any other text takes too, as an id or a name.
        _ => {
            let most = schema["maxLength"].as_u64().unwrap_or(u64::MAX);
            let most = usize::try_from(most).unwrap_or(usize::MAX);
            Uuid::nil().to_string().chars().take(most).collect()
        }
    }
}

/// `text`, as a path or a query holds it.
fn encoded(text: &str) -> String {
    let encoded: String = form_urlencoded::byte_serialize(text.as_bytes()).collect();
    // A space, which a path takes only so.
    encoded.replace('+', "%20")
}

/// Every list's `limit` is a number from 1 to 100, and `app` refuses one
/// that is out of range. Returns the path of each list that takes one.
pub async fn check_limits(app: &TestApp, document: &Value) -> Vec<String> {
    let ada = app.sign_up("ada@example.com").await;
    let mut lists = Vec::new();
    for (path, method, operation) in operations(document) {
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

            let Asked { uri, mut headers } = ask(document, &path, &operation, &[("limit", "0")]);
            headers.push((header::AUTHORIZATION, bearer(&ada)));
            let answer = app
                .send_raw(Method::GET, &uri, Body::empty(), &headers)
                .await;
            let response = answer.json_or_null();
            assert!(
                response.status == StatusCode::UNPROCESSABLE_ENTITY
                    && response.body["code"] == "page.invalid_limit",
                "{method} {uri} was answered {} {}, not 422 page.invalid_limit. If it refused \
                 another parameter, give that one an `example` that it takes.",
                response.status.as_u16(),
                response.body,
            );
        }
    }
    lists
}
