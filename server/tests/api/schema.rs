use std::{path::Path, sync::Arc};

use kernel::SystemClock;
use notifications_infrastructure::InMemoryMailbox;
use server::{Modules, build_schema};

async fn modules() -> Modules {
    Modules::in_memory(Arc::new(InMemoryMailbox::default()), Arc::new(SystemClock)).await
}

/// `server/schema.graphql` is the GraphQL contract, committed so that every
/// API change shows up in review. This test fails when the code and the
/// snapshot disagree.
#[tokio::test]
async fn graphql_schema_matches_the_committed_snapshot() {
    // As a deployment that sets neither GraphiQL nor introspection serves it.
    let sdl = build_schema(&modules().await, false).sdl();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema.graphql");

    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(&path, &sdl).expect("write schema.graphql");
        return;
    }

    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == sdl,
        "server/schema.graphql is out of date. If the schema change is intended, run\n\n    \
         UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema\n\nand commit the updated file."
    );
}

/// Introspection, `APP_GRAPHQL_INTROSPECTION`, changes what the API answers,
/// not the schema: the snapshot holds either way, and clients that read it
/// from `server/schema.graphql` lose nothing while it is off.
#[tokio::test]
async fn introspection_changes_no_type_of_the_schema() {
    let modules = modules().await;

    assert_eq!(
        build_schema(&modules, true).sdl(),
        build_schema(&modules, false).sdl()
    );
}
