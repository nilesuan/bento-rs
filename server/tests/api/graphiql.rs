//! GraphiQL and introspection: off unless a deployment's settings turn them
//! on (`APP_GRAPHIQL`, `APP_GRAPHQL_INTROSPECTION`), and GraphiQL's page
//! runs only the files it pins, under its Content Security Policy.

use std::collections::{BTreeMap, BTreeSet};

use async_graphql::parser::{parse_schema, types::TypeSystemDefinition};
use axum::{
    body::Body,
    http::{HeaderMap, Method, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use framework::build_schema;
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
        "the policy runs exactly the page's scripts: give POLICY, in \
         framework/src/graphiql.rs, the hash of each of its own"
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

/// graphql-js's introspection query, as GraphiQL 4.1.2 sends it to read the
/// schema: `getIntrospectionQuery` with GraphiQL's options, descriptions
/// and nothing more, as `graphiql.min.js` writes it, up to its last
/// fragment, `TypeRef`, which [`type_ref`] writes.
const INTROSPECTION: &str = "
    query IntrospectionQuery {
      __schema {
        queryType { name kind }
        mutationType { name kind }
        subscriptionType { name kind }
        types {
          ...FullType
        }
        directives {
          name
          description
          locations
          args {
            ...InputValue
          }
        }
      }
    }

    fragment FullType on __Type {
      kind
      name
      description
      fields(includeDeprecated: true) {
        name
        description
        args {
          ...InputValue
        }
        type {
          ...TypeRef
        }
        isDeprecated
        deprecationReason
      }
      inputFields {
        ...InputValue
      }
      interfaces {
        ...TypeRef
      }
      enumValues(includeDeprecated: true) {
        name
        description
        isDeprecated
        deprecationReason
      }
      possibleTypes {
        ...TypeRef
      }
    }

    fragment InputValue on __InputValue {
      name
      description
      type { ...TypeRef }
      defaultValue
    }
";

/// The fragment `TypeRef` of [`INTROSPECTION`], which reads `ofType`
/// `depth` times: 9 in graphql-js's, whose deepest path, `__schema` `types`
/// `fields` `args` `type`, then `ofType` 9 times and `name`, is 15 fields
/// deep.
fn type_ref(depth: usize) -> String {
    format!(
        "fragment TypeRef on __Type {{ kind name {}{}}}",
        "ofType { kind name ".repeat(depth),
        "} ".repeat(depth)
    )
}

/// The tokens of `query`, without the white space between them, which
/// means nothing to GraphQL.
fn tokens(query: &str) -> Vec<String> {
    let mut spaced = String::with_capacity(query.len());
    for c in query.chars() {
        if "{}():".contains(c) {
            spaced.extend([' ', c, ' ']);
        } else {
            spaced.push(c);
        }
    }
    spaced.split_whitespace().map(str::to_owned).collect()
}

/// The query that GraphiQL's page sends in place of GraphiQL's own to read
/// the schema: the text between backticks that starts with
/// `query IntrospectionQuery`.
fn page_introspection(page: &str) -> &str {
    let mut named = page.match_indices("query IntrospectionQuery");
    let (at, _) = named
        .next()
        .unwrap_or_else(|| panic!("the page holds no query named IntrospectionQuery: {page}"));
    assert!(named.next().is_none(), "one query has that name: {page}");
    let start = page[..at].rfind('`').expect("a backtick opens the query") + 1;
    let end = at + page[at..].find('`').expect("a backtick closes the query");
    assert!(page[start..at].trim().is_empty(), "{page}");
    let query = &page[start..end];
    // So that the page sends the text as written.
    assert!(
        !query.contains(['\\', '$']),
        "no escape or placeholder: {query}"
    );
    query
}

/// Sends `query` as GraphiQL sends the query it reads the schema with,
/// named `IntrospectionQuery`, and returns the response's body.
async fn introspect(app: &TestApp, query: &str) -> Value {
    let response = app
        .post(
            "/graphql",
            json!({ "query": query, "operationName": "IntrospectionQuery" }),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{response:?}");
    response.body
}

/// The name of each type that the schema of `app` defines, by its SDL, which
/// `server/schema.graphql` keeps. That file may still name a type that is
/// gone, while `UPDATE_SNAPSHOTS` rewrites it.
fn defined_types(app: &TestApp) -> Vec<String> {
    let sdl = build_schema(app.modules(), false).sdl();
    let schema = parse_schema(sdl).expect("the schema parses");
    schema
        .definitions
        .into_iter()
        .filter_map(|definition| match definition {
            TypeSystemDefinition::Type(definition) => Some(definition.node.name.node.to_string()),
            TypeSystemDefinition::Schema(_) | TypeSystemDefinition::Directive(_) => None,
        })
        .collect()
}

/// Adds to `cut` where, in `value`, found at `path`, a list or a non-null
/// type leaves out the type it wraps. GraphiQL builds no schema from an
/// answer that holds one: "Decorated type deeper than introspection query."
fn cut_short(value: &Value, path: &str, cut: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            let wraps = matches!(
                fields.get("kind").and_then(Value::as_str),
                Some("LIST" | "NON_NULL")
            );
            if wraps && !fields.get("ofType").is_some_and(Value::is_object) {
                cut.push(path.to_owned());
            }
            for (key, field) in fields {
                cut_short(field, &format!("{path}.{key}"), cut);
            }
        }
        Value::Array(items) => {
            for (at, item) in items.iter().enumerate() {
                let name = item["name"].as_str().map_or(at.to_string(), str::to_owned);
                cut_short(item, &format!("{path}[{name}]"), cut);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn graphiql_reads_the_schema_with_the_query_its_page_sends() {
    let app = TestApp::with_graphql(true, true).await;
    let response = app
        .send_raw(Method::GET, "/graphql", Body::empty(), &[])
        .await;
    assert_eq!(response.status, StatusCode::OK);
    let page = String::from_utf8(response.body).expect("an HTML page");

    // GraphiQL's own query, but for how deep `TypeRef` reads: 10 fields.
    let query = page_introspection(&page);
    let shallow = format!("{INTROSPECTION}{}", type_ref(4));
    assert_eq!(tokens(query), tokens(&shallow), "{query}");

    let answer = introspect(&app, query).await;
    assert!(messages(&answer).is_empty(), "{answer}");
    let schema = &answer["data"]["__schema"];
    assert_eq!(schema["queryType"]["name"], "Query", "{answer}");
    assert_eq!(schema["mutationType"]["name"], "Mutation", "{answer}");
    let types: BTreeSet<&str> = schema["types"]
        .as_array()
        .expect("a list of types")
        .iter()
        .filter_map(|definition| definition["name"].as_str())
        .collect();
    let missing: Vec<String> = defined_types(&app)
        .into_iter()
        .filter(|name| !types.contains(name.as_str()))
        .collect();
    assert!(missing.is_empty(), "types missing: {missing:?}");
    let mut cut = Vec::new();
    cut_short(schema, "__schema", &mut cut);
    assert!(
        cut.is_empty(),
        "GraphiQL's page reads a type through 4 lists and non-nulls, as many as the depth \
         limit of 10 lets it, and GraphiQL would build no schema from what it reads of these, \
         which wrap theirs in more: {cut:?}"
    );

    // GraphiQL's own, 15 fields deep, is refused as before.
    let full = introspect(&app, &format!("{INTROSPECTION}{}", type_ref(9))).await;
    assert_eq!(messages(&full), ["Query is nested too deep."], "{full}");
}

/// An operation `depth` fields deep, 5 or more: `{ __schema { queryType {
/// fields { type { ofType { … { name } } } } } } }`. Introspection's types
/// nest as deep as an operation asks.
fn nested(depth: usize) -> String {
    let wrappers = depth - 5;
    format!(
        "{{ __schema {{ queryType {{ fields {{ type {{ {}name{} }} }} }} }} }}",
        "ofType { ".repeat(wrappers),
        " }".repeat(wrappers)
    )
}

#[tokio::test]
async fn every_operation_is_held_to_a_depth_of_ten_whatever_the_settings() {
    for app in [
        TestApp::in_memory().await,
        TestApp::with_graphql(true, true).await,
    ] {
        let ten = app.graphql(&nested(10), json!({})).await;
        assert!(messages(&ten).is_empty(), "{ten}");

        let eleven = app.graphql(&nested(11), json!({})).await;
        assert_eq!(messages(&eleven), ["Query is nested too deep."], "{eleven}");
    }
}
