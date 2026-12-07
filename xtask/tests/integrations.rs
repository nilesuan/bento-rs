//! The integrations that xtask/src/integrations.rs lists match this
//! workspace: each ignored test is ignored for the reason of the integration
//! it is named after, so that a change to its file calls for it and a pull
//! request selects it; their services are those of docker-compose.yml, with
//! a health check that says when each is ready; and the files they name are
//! there.

use std::{collections::BTreeSet, fs};

use xtask::integrations::{INTEGRATIONS, declared, mispaired, test_roots};

#[test]
fn each_ignored_test_is_ignored_for_the_integration_it_is_named_after() {
    let root = xtask::workspace_root();
    let mut tests = Vec::new();
    let mut unread = BTreeSet::new();
    for file in test_roots(&root).expect("could not list the workspace's targets") {
        let (declared, not_read) = declared(&file, |path| fs::read_to_string(root.join(path)).ok());
        tests.extend(declared);
        unread.extend(not_read);
    }
    // A file that several test binaries hold is read for each of them.
    let mut seen = BTreeSet::new();
    tests.retain(|test| seen.insert((test.file.clone(), test.path.clone())));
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
            let definition = lines[at + 1..]
                .iter()
                .take_while(|line| line.is_empty() || line.starts_with("    "));
            assert!(
                enabled_health_check(definition.copied()),
                "`{service}`, which the tests of {} need, has no health check in \
                 docker-compose.yml, or one that is disabled, so `docker compose up --wait` \
                 does not wait until it answers, and the tests may start first. Give it a \
                 `healthcheck:` with a `test:`",
                integration.name
            );
        }
    }
}

/// Whether `definition`, the lines of a service in docker-compose.yml, gives
/// it a health check that runs: a `test:` other than `NONE`, and no
/// `disable: true`. It reads the block style that docker-compose.yml is
/// written in.
fn enabled_health_check<'a>(mut definition: impl Iterator<Item = &'a str>) -> bool {
    if !definition
        .by_ref()
        .any(|line| line.trim_end() == "    healthcheck:")
    {
        return false;
    }
    let mut runs = false;
    for line in definition.take_while(|line| line.trim().is_empty() || line.starts_with("      ")) {
        let field = line.split('#').next().unwrap_or_default().split_once(':');
        match field.map(|(key, value)| (key.trim(), value.trim())) {
            Some(("disable", value)) if value.eq_ignore_ascii_case("true") => return false,
            Some(("test", command)) => {
                // The form of a list, `["CMD", …]`, starts with how to run it.
                let how = command.strip_prefix('[').and_then(|list| {
                    list.split([',', ']'])
                        .next()
                        .map(|first| first.trim().trim_matches(['"', '\'']))
                });
                runs = !command.is_empty() && !matches!(how, Some("" | "NONE"));
            }
            _ => {}
        }
    }
    runs
}

#[test]
fn a_disabled_health_check_does_not_say_when_a_service_is_ready() {
    for disabled in [
        "    healthcheck:\n      test: [CMD, ping]\n      disable: true # stays off",
        "    healthcheck:\n      test: [ \"NONE\" ]",
        "    healthcheck:\n      interval: 5s",
        "    ports:\n      - \"5432:5432\"",
    ] {
        assert!(!enabled_health_check(disabled.lines()), "{disabled}");
    }
    assert!(enabled_health_check(
        "    healthcheck:\n      test: [CMD, ping]\n      disable: false".lines()
    ));
    assert!(enabled_health_check(
        "    healthcheck:\n      test: pg_isready -U bento".lines()
    ));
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
