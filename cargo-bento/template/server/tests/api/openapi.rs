//! The REST API's OpenAPI document, committed as `server/openapi.json`, and
//! the rules that every route follows.

use testing::openapi;

/// The file is the contract that REST clients rely on, so a review sees each
/// change to it. This test fails when the code and the file disagree. Where
/// the change is meant, `UPDATE_SNAPSHOTS=1` writes the file anew.
#[tokio::test]
async fn openapi_document_matches_the_committed_snapshot() {
    openapi::check_snapshot(&server::program(), env!("CARGO_MANIFEST_DIR")).await;
}

/// Each operation is a route under `/api/v1/`, has an id and a summary, and
/// answers its errors as problems. Every list takes a `limit` from 1 to 100.
#[tokio::test]
async fn every_operation_follows_the_rules_of_the_openapi_document() {
    openapi::check_rules(&server::program()).await;
}
