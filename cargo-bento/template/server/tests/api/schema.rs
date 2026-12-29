//! The GraphQL schema, committed as `server/schema.graphql`.

use testing::schema;

/// The file is the contract that GraphQL clients rely on, so a review sees
/// each change to it. This test fails when the code and the file disagree.
/// Where the change is meant, `UPDATE_SNAPSHOTS=1` writes the file anew.
#[tokio::test]
async fn graphql_schema_matches_the_committed_snapshot() {
    schema::check_snapshot(&server::program(), env!("CARGO_MANIFEST_DIR")).await;
}
