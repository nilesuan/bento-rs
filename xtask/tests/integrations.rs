//! The integrations that xtask/src/integrations.rs lists match this
//! workspace: each ignored test is ignored for one of their reasons, so
//! that a change to its file calls for it; their services are those of
//! docker-compose.yml; and the files they name are there.

use std::fs;

use xtask::integrations::{INTEGRATIONS, reasons_in, rust_files};

#[test]
fn each_ignored_test_needs_the_service_of_an_integration() {
    let root = xtask::workspace_root();
    let files = rust_files(&root).expect("could not list the workspace's files");
    assert!(
        files.len() > 100,
        "expected the workspace's files, found {}",
        files.len()
    );

    let mut ignored = 0;
    let mut problems = Vec::new();
    for path in files {
        let Ok(contents) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        for reason in reasons_in(&contents) {
            ignored += 1;
            if !INTEGRATIONS
                .iter()
                .any(|integration| reason.starts_with(integration.reason))
            {
                problems.push(format!("{}: \"{reason}\"", path.display()));
            }
        }
    }
    assert!(ignored > 40, "expected the ignored tests, found {ignored}");
    assert!(
        problems.is_empty(),
        "these tests are ignored for a reason that no integration of \
         xtask/src/integrations.rs gives, so no pull request would run them. \
         Start the reason as the integration whose service the test needs \
         does, or add the integration:\n{}",
        problems.join("\n")
    );
}

#[test]
fn each_service_is_one_of_docker_compose() {
    let compose = fs::read_to_string(xtask::workspace_root().join("docker-compose.yml"))
        .expect("could not read docker-compose.yml");
    for integration in INTEGRATIONS {
        for service in integration.services {
            assert!(
                compose.lines().any(|line| line == format!("  {service}:")),
                "{} needs `{service}`, which docker-compose.yml does not define",
                integration.name
            );
        }
    }
}

#[test]
fn each_file_an_integration_names_is_there() {
    let root = xtask::workspace_root();
    for integration in INTEGRATIONS {
        for file in integration.files {
            let file = file.trim_start_matches('!');
            if file.contains('*') {
                continue;
            }
            assert!(
                root.join(file.trim_end_matches('/')).exists(),
                "{} names {file}, which is not in the workspace",
                integration.name
            );
        }
    }
}
