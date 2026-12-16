//! GraphiQL and introspection: off unless a deployment's settings turn them
//! on (`APP_GRAPHIQL`, `APP_GRAPHQL_INTROSPECTION`), and GraphiQL's page
//! runs only the files it pins, under its Content Security Policy.

use std::collections::{BTreeMap, BTreeSet};

use axum::{
    body::Body,
    http::{HeaderMap, Method, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::support::TestApp;

const SCHEMA: &str = "{ __schema { queryType { name } } }";
const TYPE: &str = r#"{ __type(name: "Query") { name } }"#;
/// A field that `Query` lacks, one letter from `enabledFeatures`.
const UNKNOWN_FIELD: &str = "{ enabledFeature }";
/// An argument that `users` lacks, one letter from `first`.
const UNKNOWN_ARGUMENT: &str = "{ users(firsts: 1) { nodes { id } } }";

/// The messages of the errors in a GraphQL response's `body`.
fn messages(body: &Value) -> Vec<&str> {
    body["errors"]
        .as_array()
        .map(|errors| {
            errors
                .iter()
                .filter_map(|error| error["message"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

/// Asks for `query`'s unknown name, and returns the error that says so.
async fn unknown(app: &TestApp, query: &str, says: &str) -> String {
    let body = app.graphql(query, json!({})).await;
    let errors = messages(&body);
    let error = errors.iter().find(|message| message.contains(says));
    error
        .unwrap_or_else(|| panic!("no error says {says:?}: {body}"))
        .to_string()
}

#[tokio::test]
async fn a_deployment_that_sets_neither_serves_no_graphiql_and_no_schema() {
    let app = TestApp::in_memory().await;

    let page = app.get("/graphql").await;
    assert_eq!(page.status, StatusCode::METHOD_NOT_ALLOWED, "{page:?}");
    assert_eq!(page.body["code"], "request.method_not_allowed");
    assert_eq!(page.headers[header::ALLOW], "POST");
    for (query, field) in [(SCHEMA, "__schema"), (TYPE, "__type")] {
        let body = app.graphql(query, json!({})).await;
        assert_eq!(body["data"][field], Value::Null, "{body}");
        assert!(messages(&body).is_empty(), "{body}");
    }
    for (query, says) in [
        (UNKNOWN_FIELD, r#"Unknown field "enabledFeature""#),
        (UNKNOWN_ARGUMENT, r#"Unknown argument "firsts""#),
    ] {
        let error = unknown(&app, query, says).await;
        assert!(!error.contains("Did you mean"), "{error}");
    }
}

#[tokio::test]
async fn introspection_alone_reads_the_schema_and_serves_no_graphiql() {
    let app = TestApp::with_graphql(false, true).await;

    let page = app.get("/graphql").await;
    assert_eq!(page.status, StatusCode::METHOD_NOT_ALLOWED, "{page:?}");
    assert_eq!(page.headers[header::ALLOW], "POST");
    let schema = app.graphql(SCHEMA, json!({})).await;
    assert_eq!(
        schema["data"]["__schema"]["queryType"]["name"], "Query",
        "{schema}"
    );
    let query = app.graphql(TYPE, json!({})).await;
    assert_eq!(query["data"]["__type"]["name"], "Query", "{query}");
    assert!(
        unknown(&app, UNKNOWN_FIELD, "Unknown field")
            .await
            .ends_with(r#"Did you mean "enabledFeatures"?"#)
    );
    assert!(
        unknown(&app, UNKNOWN_ARGUMENT, "Unknown argument")
            .await
            .ends_with(r#"Did you mean "first"?"#)
    );
}

/// The start tags `<name …>` in `page`, each up to its `>`.
fn tags<'a>(page: &'a str, name: &str) -> Vec<&'a str> {
    page.match_indices(&format!("<{name}"))
        .map(|(at, _)| {
            let tag = &page[at..];
            &tag[..=tag.find('>').expect("a tag ends")]
        })
        .filter(|tag| tag[name.len() + 1..].starts_with(|c: char| c.is_whitespace() || c == '>'))
        .collect()
}

/// The value of the attribute `name` in `tag`, which the page writes
/// `name="value"`, without spaces in the value.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.split_whitespace().find_map(|part| {
        part.strip_prefix(name)?
            .strip_prefix("=\"")?
            .split('"')
            .next()
    })
}

/// Checks that `tag` loads a file of a package from unpkg.com, at an exact
/// version, with its SHA-384, and returns its address.
fn pinned<'a>(tag: &'a str, address: &str) -> &'a str {
    let url = attribute(tag, address).unwrap_or_else(|| panic!("no {address}: {tag}"));
    let package = url
        .strip_prefix("https://unpkg.com/")
        .and_then(|path| path.split('/').next())
        .unwrap_or_else(|| panic!("not from unpkg.com: {url}"));
    let (_, version) = package
        .rsplit_once('@')
        .unwrap_or_else(|| panic!("no version: {url}"));
    let numbers: Vec<&str> = version.split('.').collect();
    assert!(
        numbers.len() == 3
            && numbers
                .iter()
                .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())),
        "not an exact version: {url}"
    );
    let integrity = attribute(tag, "integrity").unwrap_or_else(|| panic!("no integrity: {tag}"));
    let hash = integrity
        .strip_prefix("sha384-")
        .unwrap_or_else(|| panic!("not a SHA-384: {tag}"));
    assert_eq!(
        STANDARD.decode(hash).map(|hash| hash.len()),
        Ok(48),
        "{tag}"
    );
    assert_eq!(attribute(tag, "crossorigin"), Some("anonymous"), "{tag}");
    url
}

/// The policy in `headers`, as each directive's sources, by its name.
fn policy(headers: &HeaderMap) -> BTreeMap<&str, BTreeSet<&str>> {
    let policy = headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .expect("a policy in ASCII");
    policy
        .split(';')
        .map(|directive| {
            let mut words = directive.split_whitespace();
            let name = words.next().expect("a directive has a name");
            (name, words.collect())
        })
        .collect()
}

#[tokio::test]
async fn graphiql_serves_the_pinned_page_under_its_policy() {
    let app = TestApp::with_graphql(true, true).await;

    let response = app
        .send_raw(Method::GET, "/graphql", Body::empty(), &[])
        .await;

    assert_eq!(response.status, StatusCode::OK);
    let headers = &response.headers;
    assert_eq!(headers[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    let page = String::from_utf8(response.body).expect("an HTML page");

    // Each script and stylesheet: an exact version, with its hash.
    let scripts = tags(&page, "script");
    let mut script_sources: BTreeSet<String> = scripts
        .iter()
        .filter(|tag| attribute(tag, "src").is_some())
        .map(|tag| pinned(tag, "src").to_owned())
        .collect();
    let links = tags(&page, "link");
    let stylesheets: Vec<&str> = links
        .iter()
        .filter(|tag| attribute(tag, "rel") == Some("stylesheet"))
        .map(|tag| pinned(tag, "href"))
        .collect();
    assert_eq!((script_sources.len(), stylesheets.len()), (3, 1), "{page}");
    // Its icon is in the page, so the browser fetches none.
    for tag in links
        .iter()
        .filter(|tag| attribute(tag, "rel") != Some("stylesheet"))
    {
        assert_eq!(attribute(tag, "rel"), Some("icon"), "{tag}");
        assert!(
            attribute(tag, "href").is_some_and(|href| href.starts_with("data:")),
            "{tag}"
        );
    }
    // Nothing else loads anything.
    assert_eq!(page.matches("src=").count(), script_sources.len(), "{page}");
    assert_eq!(page.matches("href=").count(), links.len(), "{page}");

    // The page's own scripts, by their hashes.
    for tag in scripts.iter().filter(|tag| attribute(tag, "src").is_none()) {
        assert_eq!(*tag, "<script>", "an inline script has no attributes");
    }
    for script in page.split("<script>").skip(1) {
        let (script, _) = script.split_once("</script>").expect("a script ends");
        let digest: [u8; 32] = Sha256::digest(script.as_bytes()).into();
        let hash = format!("'sha256-{}'", STANDARD.encode(digest));
        script_sources.insert(hash);
    }

    let policy = policy(headers);
    let sources = |directive| policy.get(directive).cloned().unwrap_or_default();
    let expected: BTreeSet<&str> = script_sources.iter().map(String::as_str).collect();
    assert_eq!(
        sources("script-src"),
        expected,
        "the policy runs exactly the page's scripts: give POLICY, in server/src/graphiql.rs, \
         the hash of each of its own"
    );
    let mut styles: BTreeSet<&str> = stylesheets.into_iter().collect();
    styles.insert("'unsafe-inline'");
    assert_eq!(sources("style-src"), styles);
    for (directive, only) in [
        ("default-src", "'none'"),
        ("connect-src", "'self'"),
        ("img-src", "data:"),
        ("font-src", "data:"),
        ("base-uri", "'none'"),
        ("form-action", "'none'"),
        ("frame-ancestors", "'none'"),
    ] {
        assert_eq!(sources(directive), BTreeSet::from([only]), "{directive}");
    }
    assert_eq!(policy.len(), 9, "{policy:?}");

    // The schema it reads, and the route's methods.
    let schema = app.graphql(SCHEMA, json!({})).await;
    assert_eq!(schema["data"]["__schema"]["queryType"]["name"], "Query");
    let refused = app.send(Method::DELETE, "/graphql", None, None).await;
    assert_eq!(refused.headers[header::ALLOW], "GET,HEAD,POST");
}
