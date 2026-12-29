//! What `bento routes` prints: each REST operation and GraphQL root field.

use std::collections::BTreeSet;

use framework::{InMemory, Off, Settings, routes};
use serde_json::{Value, json};

use crate::{
    openapi::{document, operations},
    support::TestApp,
};

/// The document's operations and the fields that introspection names are
/// listed, once each, and nothing else is.
#[tokio::test]
async fn every_operation_and_every_root_field_is_listed_once() {
    let modules = server::program().in_memory(InMemory::default()).await;
    let modules = modules.expect("the modules start");
    let app = TestApp::with_graphql(false, true).await;
    let query = "{ __schema { queryType { fields { name } } mutationType { fields { name } } } }";
    let schema = app.graphql(query, json!({})).await["data"]["__schema"].clone();
    let fields = |root: &str, kind: &str| -> Vec<String> {
        schema[root]["fields"]
            .as_array()
            .expect("introspection names the fields")
            .iter()
            .map(|field| format!("{kind}\t{}", field["name"].as_str().expect("a name")))
            .collect()
    };
    let mut expected: Vec<String> = operations(&document().await)
        .iter()
        .map(|(path, method, _): &(String, String, Value)| {
            format!("{}\t{path}", method.to_uppercase())
        })
        .collect();
    expected.extend(fields("queryType", "query"));
    expected.extend(fields("mutationType", "mutation"));

    let printed = routes(&modules, true);

    let listed: Vec<&str> = printed.lines().collect();
    assert_eq!(listed.len(), expected.len(), "{printed}");
    assert_eq!(
        listed.into_iter().collect::<BTreeSet<_>>(),
        expected.iter().map(String::as_str).collect()
    );
}

/// As where a deployment turns neither GraphQL nor the module on.
#[tokio::test]
async fn what_is_off_is_not_listed() {
    let memory = InMemory {
        settings: Settings::for_tests().without("files", Off::NeverRan),
        ..InMemory::default()
    };
    let modules = server::program().in_memory(memory).await;

    let printed = routes(&modules.expect("the modules start"), false);

    assert!(printed.contains("GET\t/api/v1/users/me\n"), "{printed}");
    for off in ["query\t", "mutation\t", "/api/v1/files"] {
        assert!(!printed.contains(off), "{printed}");
    }
}
