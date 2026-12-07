//! The integrations that xtask/src/integrations.rs lists match this
//! workspace: each ignored test is ignored for the reason of the integration
//! it is named after, so that a change to its file calls for it and a pull
//! request selects it; their services are those of docker-compose.yml, with
//! a health check that says when each is ready; and the files they name are
//! there.

use std::fs;

use xtask::affected::load;
use xtask::integrations::{INTEGRATIONS, declared, mispaired};

#[test]
fn each_ignored_test_is_ignored_for_the_integration_it_is_named_after() {
    let root = xtask::workspace_root();
    let packages = load(&root).expect("could not inspect the workspace");
    let (tests, unread) = declared(&root, &packages).expect("could not read the workspace's files");
    assert!(
        unread.is_empty(),
        "xtask could not read the syntax of {unread:?}, so it does not know which tests they \
         ignore. If they compile, a newer syn reads them"
    );
    assert!(
        tests.len() > 100,
        "expected the ignored tests, found {}",
        tests.len()
    );
    let problems = mispaired(&tests);
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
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

/// `docker compose up --wait`, which CI and the commands of `cargo xtask
/// affected` start the services with, waits for each health check to pass.
/// A service without one counts as ready once it starts, before it answers.
#[test]
fn each_service_says_when_it_is_ready() {
    let compose = fs::read_to_string(xtask::workspace_root().join("docker-compose.yml"))
        .expect("could not read docker-compose.yml");
    let lines: Vec<&str> = compose.lines().collect();
    for integration in INTEGRATIONS {
        for service in integration.services {
            let Some(at) = lines
                .iter()
                .position(|line| *line == format!("  {service}:"))
            else {
                // each_service_is_one_of_docker_compose says so.
                continue;
            };
            let mut definition = lines[at + 1..]
                .iter()
                .take_while(|line| line.is_empty() || line.starts_with("    "));
            assert!(
                definition.any(|line| *line == "    healthcheck:"),
                "`{service}`, which the tests of {} need, has no health check in \
                 docker-compose.yml, so `docker compose up --wait` does not wait until it \
                 answers, and the tests may start first. Give it one",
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
