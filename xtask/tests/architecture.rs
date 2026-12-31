//! Runs Bento's checks on this project, so that `cargo test` fails as soon as
//! a crate breaks the dependency rule. The failure message explains each
//! violation and how to fix it.

#[test]
fn the_project_follows_the_architecture_rules() {
    let violations = checks::architecture::check(&checks::workspace_root())
        .expect("could not inspect the project");
    assert!(
        violations.is_empty(),
        "\n\n{}\n",
        violations
            .iter()
            .map(|violation| format!("- {violation}"))
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}
