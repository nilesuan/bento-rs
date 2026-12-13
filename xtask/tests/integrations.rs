//! The integrations that xtask/src/integrations.rs lists match this
//! workspace: each ignored test is ignored for the reason of the integration
//! it is named after, so that a change to its file calls for it and a pull
//! request selects it; their services are those of docker-compose.yml, with
//! a health check that says when each is ready; and the files they name are
//! there.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{collections::BTreeSet, fs, path::Path};

use xtask::integrations::{Build, INTEGRATIONS, declared, mispaired, test_roots};

#[test]
fn each_ignored_test_is_ignored_for_the_integration_it_is_named_after() {
    let root = xtask::workspace_root();
    let roots = test_roots(&root).expect("could not list the workspace's targets");
    assert!(
        roots
            .iter()
            .any(|file| file == Path::new("xtask/tests/integrations.rs")),
        "expected the files that the workspace's test binaries start from, this one among \
         them: {roots:?}"
    );
    let mut tests = Vec::new();
    let mut unread = BTreeSet::new();
    // In any build: a test that a `cfg` leaves out on this machine runs on
    // another.
    for file in roots {
        let found = declared(&file, Build::Any, |path| {
            fs::read_to_string(root.join(path)).ok()
        });
        tests.extend(found.tests);
        unread.extend(found.unread);
    }
    // A file that several test binaries hold is read for each of them. A
    // test declared again with another reason, under another `cfg`, stays.
    let mut seen = BTreeSet::new();
    tests.retain(|test| seen.insert((test.file.clone(), test.path.clone(), test.reason.clone())));
    assert!(
        unread.is_empty(),
        "xtask could not read the syntax of {unread:?}, so it does not know which tests they \
         ignore. If they compile, a newer syn reads them"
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
                 docker-compose.yml that runs a command, so `docker compose up --wait` does not \
                 wait until it answers, and the tests may start first. Give it a \
                 `healthcheck:` whose `test:` runs one, written as the others are",
                integration.name
            );
        }
    }
}

/// Whether `definition`, the lines of a service in docker-compose.yml, gives
/// it a health check that runs a command, as Compose reads it: a `test:`
/// that is a string, which Compose runs with `CMD-SHELL`, or a list, in
/// brackets or of `- ` items, that says to run a command with `CMD` or
/// `CMD-SHELL` and gives it; and no `disable: true`. It reads the block
/// style that docker-compose.yml is written in, and refuses what it does not
/// read, such as an alias, rather than guess.
fn enabled_health_check<'a>(definition: impl Iterator<Item = &'a str>) -> bool {
    let lines: Vec<&str> = definition.map(uncommented).collect();
    let Some(at) = lines
        .iter()
        .position(|line| line.trim_end() == "    healthcheck:")
    else {
        return false;
    };
    let check: Vec<&str> = lines[at + 1..]
        .iter()
        .copied()
        .take_while(|line| line.trim().is_empty() || line.starts_with("      "))
        .collect();
    let mut runs = false;
    for (index, line) in check.iter().enumerate() {
        // A key of the health check, not a line of a value under one.
        let Some((key, value)) = line
            .strip_prefix("      ")
            .filter(|entry| !entry.starts_with(' '))
            .and_then(|entry| entry.split_once(':'))
        else {
            continue;
        };
        let value = value.trim();
        // A key in quotes is the same key to Compose. One this does not
        // read, such as one with an anchor, is refused.
        let Some(key) = scalar(key) else {
            return false;
        };
        match key.as_str() {
            "disable"
                if scalar(value).is_none_or(|disable| disable.eq_ignore_ascii_case("true")) =>
            {
                return false;
            }
            "test" => {
                // The lines under it: those indented further, and the items
                // of a list that YAML lets start where the key does.
                let under: Vec<&str> = check[index + 1..]
                    .iter()
                    .copied()
                    .take_while(|line| {
                        line.trim().is_empty()
                            || line.starts_with("       ")
                            || line.trim_end() == "      -"
                            || line.starts_with("      - ")
                    })
                    .filter(|line| !line.trim().is_empty())
                    .collect();
                runs = test(value, &under).is_some_and(|test| gives_a_command(&test));
            }
            _ => {}
        }
    }
    runs
}

/// What a health check's `test:` runs, as Compose reads it.
enum Test {
    /// A string, which Compose runs with `CMD-SHELL`.
    Shell(String),
    /// A list: how to run the command, `CMD`, `CMD-SHELL` or `NONE`, then the
    /// command.
    List(Vec<String>),
}

/// What `test:` holds, from `value`, what follows the key on its line, and
/// `under`, the lines under it: `None` for a form this does not read.
fn test(value: &str, under: &[&str]) -> Option<Test> {
    if value.is_empty() {
        // A list of `- ` items, one a line, or nothing.
        return under
            .iter()
            .map(|line| {
                let item = line.trim().strip_prefix('-')?;
                if item.is_empty() || item.starts_with(' ') {
                    scalar(item)
                } else {
                    None
                }
            })
            .collect::<Option<Vec<String>>>()
            .map(Test::List);
    }
    if let Some(list) = value.strip_prefix('[') {
        return flow_list(list).map(Test::List);
    }
    // A block scalar, such as `>-`: the lines under it.
    if let Some(indicators) = value.strip_prefix(['|', '>']) {
        return indicators
            .chars()
            .all(|indicator| matches!(indicator, '-' | '+' | '1'..='9'))
            .then(|| {
                Test::Shell(
                    under
                        .iter()
                        .map(|line| line.trim())
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            });
    }
    scalar(value).map(Test::Shell)
}

/// Whether `test` gives a command to run: a string that holds one, or a
/// list that says to run one, with `CMD` or `CMD-SHELL`, and gives it.
fn gives_a_command(test: &Test) -> bool {
    match test {
        Test::Shell(command) => !command.trim().is_empty(),
        Test::List(list) => list
            .split_first()
            .is_some_and(|(how, command)| match how.as_str() {
                "CMD" => command.iter().any(|part| !part.trim().is_empty()),
                // The shell runs the string after `CMD-SHELL`, and takes
                // the rest as its arguments: an empty string runs nothing,
                // and passes.
                "CMD-SHELL" => command.first().is_some_and(|part| !part.trim().is_empty()),
                _ => false,
            }),
    }
}

/// `line` without its comment: from a `#` at its start, or after a space,
/// that no quotes hold.
fn uncommented(line: &str) -> &str {
    let mut quote = None;
    let mut escape = false;
    let mut previous = ' ';
    for (at, character) in line.char_indices() {
        if escape {
            escape = false;
            previous = character;
            continue;
        }
        match quote {
            // `\"` in double quotes, and `''` in single quotes, hold a quote.
            Some('"') if character == '\\' => escape = true,
            Some('\'') if character == '\'' && line[at + 1..].starts_with('\'') => escape = true,
            Some(open) if character == open => quote = None,
            Some(_) => {}
            None if character == '#' && previous.is_whitespace() => return &line[..at],
            // A quote opens a string only where a value starts.
            None if matches!(character, '"' | '\'')
                && (previous.is_whitespace() || matches!(previous, '[' | ',')) =>
            {
                quote = Some(character);
            }
            None => {}
        }
        previous = character;
    }
    line
}

/// The string that `value`, a whole value on one line, holds: `None` for
/// what [`scalar_at`] does not read, or for text after its closing quote.
fn scalar(value: &str) -> Option<String> {
    let (scalar, rest) = scalar_at(value, &[])?;
    rest.trim().is_empty().then_some(scalar)
}

/// The string that `text` starts with, decoded, and what follows it: one in
/// double quotes, with its escapes, or in single quotes, or a plain one, up
/// to any of `ends`. `None` for what this does not read: an alias, an
/// anchor, a tag, a mapping, a list, a block scalar, or a quote left open.
fn scalar_at<'a>(text: &'a str, ends: &[char]) -> Option<(String, &'a str)> {
    let text = text.trim_start();
    let mut characters = text.char_indices();
    match characters.next() {
        Some((_, '"')) => {
            let mut decoded = String::new();
            while let Some((at, character)) = characters.next() {
                match character {
                    '"' => return Some((decoded, &text[at + 1..])),
                    '\\' => decoded.push(match characters.next()?.1 {
                        'n' => '\n',
                        't' => '\t',
                        other => other,
                    }),
                    other => decoded.push(other),
                }
            }
            None
        }
        Some((_, '\'')) => {
            let mut decoded = String::new();
            while let Some((at, character)) = characters.next() {
                if character != '\'' {
                    decoded.push(character);
                } else if text[at + 1..].starts_with('\'') {
                    // `''` is a quote.
                    characters.next();
                    decoded.push('\'');
                } else {
                    return Some((decoded, &text[at + 1..]));
                }
            }
            None
        }
        Some((_, '*' | '&' | '!' | '{' | '[' | '|' | '>')) => None,
        _ => {
            let end = text.find(ends).unwrap_or(text.len());
            Some((text[..end].trim_end().to_owned(), &text[end..]))
        }
    }
}

/// The items of a list in brackets, from what follows its `[`, decoded:
/// `None` when it does not end on its line, or holds what [`scalar_at`]
/// does not read.
fn flow_list(list: &str) -> Option<Vec<String>> {
    let mut items = Vec::new();
    let mut rest = list.trim_start();
    while !rest.starts_with(']') {
        let (item, after) = scalar_at(rest, &[',', ']'])?;
        items.push(item);
        rest = after.trim_start();
        if let Some(next) = rest.strip_prefix(',') {
            rest = next.trim_start();
        } else if !rest.starts_with(']') {
            return None;
        }
    }
    rest[1..].trim().is_empty().then_some(items)
}

#[test]
fn a_health_check_says_when_a_service_is_ready_only_if_it_runs_a_command() {
    let check = |lines: &str| format!("    healthcheck:\n{lines}");
    for refused in [
        "      test: [CMD, ping]\n      disable: true # stays off",
        "      test: [CMD, ping]\n      disable: \"true\"",
        "      test: [CMD, ping]\n      \"disable\": true",
        "      test: [CMD, ping]\n      'disable': true",
        "      test: [CMD, ping]\n      &off disable: true",
        "      test: [ \"NONE\" ]",
        "      test:\n        - NONE",
        "      test: \"\"",
        "      test: ''",
        "      test: [\"CMD-SHELL\", \"\"]",
        "      test: [\"CMD-SHELL\", \"\", ping]",
        "      test: [CMD]",
        "      test: []",
        "      test:",
        "      test: *probe",
        "      interval: 5s",
    ] {
        assert!(!enabled_health_check(check(refused).lines()), "{refused}");
    }
    assert!(!enabled_health_check(
        "    ports:\n      - \"5432:5432\"".lines()
    ));
    for accepted in [
        "      test: [CMD, ping]\n      disable: false",
        "      test: [CMD, ping]\n      \"disable\": false",
        "      test: pg_isready -U bento",
        "      test: [\"CMD-SHELL\", \"pg_isready -U bento -d bento\"]",
        "      test:\n        - \"CMD-SHELL\"\n        - \"pg_isready -U bento -d bento\"",
        "      test:\n      - CMD\n      - ping\n      interval: 5s",
        "      test: [CMD-SHELL, 'echo it''s up, # and ready']  # a comment",
        "      test: \"a, b # c\"",
        "      test: >-\n        pg_isready\n        -U bento",
    ] {
        assert!(enabled_health_check(check(accepted).lines()), "{accepted}");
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
