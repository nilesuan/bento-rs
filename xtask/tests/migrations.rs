//! The migrations rules hold for every migration in the workspace.

use xtask::migrations::{all, lint, modules};

#[test]
fn every_migration_follows_the_rules() {
    let root = xtask::workspace_root();
    let modules = modules(&root).expect("the modules directory");
    let migrations = all(&root).expect("the migrations");
    assert!(!migrations.is_empty(), "found no migration");

    let mut problems = Vec::new();
    for migration in &migrations {
        let sql = std::fs::read_to_string(root.join(&migration.path)).expect("readable");
        for finding in lint(&migration.module, &modules, &sql) {
            problems.push(format!(
                "{}:{}: {}",
                migration.path.display(),
                finding.line,
                finding.message
            ));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
