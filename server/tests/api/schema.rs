use std::{path::Path, sync::Arc};

use kernel::SystemClock;
use notifications_infrastructure::InMemoryMailbox;
use server::{Modules, build_schema};

/// `server/schema.graphql` is the GraphQL contract, committed so that every
/// API change shows up in review. This test fails when the code and the
/// snapshot disagree.
#[tokio::test]
async fn graphql_schema_matches_the_committed_snapshot() {
    let modules =
        Modules::in_memory(Arc::new(InMemoryMailbox::default()), Arc::new(SystemClock)).await;
    let sdl = build_schema(&modules).sdl();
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
