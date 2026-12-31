//! The policies that each module ships, committed as
//! `server/built-ins.json`, with the built-in roles.

use testing::built_ins;

/// A server that starts writes its modules' policies to the database, but not
/// over those of a higher `revision`: an older build leaves a newer one's as
/// they are. So this test fails when a module's policies change and the
/// `revision` in its `MODULE_ACCESS` does not, and when the file is out of
/// date. `UPDATE_SNAPSHOTS=1` writes the file anew.
#[test]
fn built_ins_match_their_revision_and_the_committed_snapshot() {
    built_ins::check_snapshot(&server::program(), env!("CARGO_MANIFEST_DIR"));
}
