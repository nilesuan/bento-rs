//! The GraphQL schema, committed as `server/schema.graphql`.

use std::path::Path;

use framework::{Program, build_schema};

use crate::{app::modules, snapshots};

/// Fails unless `schema.graphql` in `folder`, which is the `server` crate's
/// own (`env!("CARGO_MANIFEST_DIR")`), is the GraphQL schema of `program`:
/// the contract that clients rely on, so a change to it is one that a review
/// sees. With `UPDATE_SNAPSHOTS` set it writes the file instead, and so it
/// does where there is none yet, but not in CI.
pub async fn check_snapshot(program: &Program, folder: impl AsRef<Path>) {
    // As a deployment that sets neither GraphiQL nor introspection serves it.
    let schema = build_schema(&modules(program).await, false).sdl();
    snapshots::check(
        &folder.as_ref().join("schema.graphql"),
        &schema,
        "server/schema.graphql is out of date. If the schema change is intended, run\n\n    \
         UPDATE_SNAPSHOTS=1 cargo test -p server --test api schema\n\nand commit the updated file.",
    );
}
