use framework::{InMemory, build_schema};
use testing::schema;

/// `server/schema.graphql` is the GraphQL contract, committed so that every
/// API change shows up in review. This test fails when the code and the
/// snapshot disagree.
#[tokio::test]
async fn graphql_schema_matches_the_committed_snapshot() {
    schema::check_snapshot(&server::program(), env!("CARGO_MANIFEST_DIR")).await;
}

/// Introspection, `APP_GRAPHQL_INTROSPECTION`, changes what the API answers,
/// not the schema: the snapshot holds either way, and clients that read it
/// from `server/schema.graphql` lose nothing while it is off.
#[tokio::test]
async fn introspection_changes_no_type_of_the_schema() {
    let modules = server::program().in_memory(InMemory::default()).await;
    let modules = modules.expect("the modules start");

    assert_eq!(
        build_schema(&modules, true).sdl(),
        build_schema(&modules, false).sdl()
    );
}
