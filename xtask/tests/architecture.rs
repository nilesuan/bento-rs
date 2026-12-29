//! Runs the architecture check on this workspace, so `cargo test` fails as
//! soon as a crate breaks the dependency rule. The failure message explains
//! each violation and how to fix it.

#[test]
fn the_workspace_follows_the_architecture_rules() {
    let violations = checks::architecture::check(&checks::workspace_root())
        .expect("could not inspect the workspace");
    assert!(
        violations.is_empty(),
        "\n\n{}\n\nThe rules and their reasons are in docs/architecture.md.\n",
        violations
            .iter()
            .map(|violation| format!("- {violation}"))
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
