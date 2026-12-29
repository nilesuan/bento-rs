//! The migrations rules hold for every migration in the workspace.

use std::path::Path;

use checks::migrations::{EXCEPTIONS, all, lint, lint_merged, modules};

#[test]
fn every_migration_follows_the_rules() {
    let root = checks::workspace_root();
    let modules = modules(&root).expect("the modules directory");
    let migrations = all(&root).expect("the migrations");
    assert!(!migrations.is_empty(), "found no migration");

    let mut problems = Vec::new();
    for migration in &migrations {
        let sql = std::fs::read_to_string(root.join(&migration.path)).expect("readable");
        for finding in lint_merged(migration, &modules, &sql) {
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

/// An entry that matches nothing, such as one for a module since removed,
/// is taken off the list.
#[test]
fn every_exception_is_for_a_finding_on_a_migration() {
    let root = checks::workspace_root();
    let modules = modules(&root).expect("the modules directory");
    let migrations = all(&root).expect("the migrations");
    for exception in EXCEPTIONS {
        let migration = migrations
            .iter()
            .find(|migration| migration.path == Path::new(exception.path));
        let findings = migration.map_or_else(Vec::new, |migration| {
            let sql = std::fs::read_to_string(root.join(&migration.path)).expect("readable");
            lint(&migration.module, &modules, &sql)
        });
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.starts_with(exception.finding)),
            "take this off `EXCEPTIONS`, since the check finds no such thing there: \
             {exception:#?}\nIt finds {findings:#?}"
        );
    }
}
