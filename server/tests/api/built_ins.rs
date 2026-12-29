use testing::built_ins;

/// `server/built-ins.json` holds the built-in policies that each module
/// ships, with the built-in roles among the access module's, and the
/// revision that its `MODULE_ACCESS` gives them. This test fails when a
/// module's built-ins change and its revision does not, and when the
/// snapshot is out of date.
#[test]
fn built_ins_match_their_revision_and_the_committed_snapshot() {
    built_ins::check_snapshot(&server::program(), env!("CARGO_MANIFEST_DIR"));
}
