//! Each step that runs one of ClusterFuzzLite's images runs the script that
//! [`SCRIPT`] holds before the image's own entrypoint, and every workflow
//! holds the same script
//! ([ADR 0095](../../docs/adr/0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)).
//!
//! ClusterFuzzLite finds an artifact, such as a fuzz target's corpus, by
//! listing every artifact of the repository, 100 a page, and it stops only
//! once it has seen as many as its first page counted. When the list changes
//! while it reads, it asks for empty pages until GitHub refuses, and by then
//! it has spent the hour's API requests of every run of the repository. The
//! script ends that loop at a page with no items.
//!
//! The check reads the workflows line by line, in the block style that
//! [`crate::workflows`] requires where a job or a step may be: one key a
//! line. A step whose `uses:` names an image under [`IMAGES`] passes when
//! its `with:` holds `entrypoint: python3`, and `args:`, a folded block,
//! that run the script and then the image's entrypoint, which [`ENTRYPOINTS`]
//! names; and when the `env:` of the step, of its job or of the workflow
//! holds the script. The script is a literal block, `|`, the same wherever a
//! workflow holds it.

use std::{fs, path::Path};

use crate::workflows::{self, WORKFLOWS};

/// The images of ClusterFuzzLite, as a step's `uses:` names them.
pub const IMAGES: &str = "docker://gcr.io/oss-fuzz-base/clusterfuzzlite-";

/// Each image of ClusterFuzzLite that a step may run, by its name after
/// [`IMAGES`], with the entrypoint that the image's config names.
pub const ENTRYPOINTS: &[(&str, &str)] = &[
    (
        "build-fuzzers",
        "/opt/oss-fuzz/infra/cifuzz/build_fuzzers_entrypoint.py",
    ),
    (
        "run-fuzzers",
        "/opt/oss-fuzz/infra/cifuzz/run_fuzzers_entrypoint.py",
    ),
];

/// The variable of the environment that holds the script.
pub const SCRIPT: &str = "STOP_AT_THE_LAST_PAGE";

/// What a step's `args` give `python3` before the image's entrypoint: the
/// script.
pub const RUN_SCRIPT: &str = r#"-c "import os; exec(os.environ['STOP_AT_THE_LAST_PAGE'])""#;

/// Checks the workflows under `root`. Returns one message per problem; each
/// names the file and the line, and says how to fix it.
///
/// It reads each file that [`crate::workflows::check`] reads, and leaves to
/// that check what cannot be read.
pub fn check(root: &Path) -> Vec<String> {
    let dir = root.join(WORKFLOWS);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<(String, String)> = entries
        .filter_map(Result::ok)
        .filter(|entry| workflows::is_workflow(&entry.file_name().to_string_lossy()))
        .filter(|entry| fs::metadata(entry.path()).is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = format!("{WORKFLOWS}/{}", entry.file_name().to_string_lossy());
            fs::read_to_string(entry.path())
                .ok()
                .map(|text| (name, text))
        })
        .collect();
    files.sort();
    problems(&files)
}

/// What is wrong with the workflows `files`, each a path, relative to the
/// root, and its text.
pub fn problems(files: &[(String, String)]) -> Vec<String> {
    let mut found = Vec::new();
    // Each script that a workflow holds: where, and its text.
    let mut scripts: Vec<(String, usize, String)> = Vec::new();
    for (path, text) in files {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let raw: Vec<&str> = text.lines().collect();
        let lines = significant(&raw);
        // The column of the key whose block scalar the lines below belong to,
        // such as a `run: |` script: text, whatever they hold.
        let mut scalar = None;
        for (at, line) in lines.iter().enumerate() {
            if let Some(column) = scalar {
                if line.indent > column {
                    continue;
                }
                scalar = None;
            }
            let Some((key, value)) = entry(item(line.text)) else {
                continue;
            };
            if value.starts_with(['|', '>']) {
                scalar = Some(key_column(*line));
            }
            if key == SCRIPT {
                match block(&raw, line, value, '|') {
                    Some(script) => scripts.push((path.clone(), line.number, script)),
                    None => found.push(format!(
                        "{path}:{number}: {SCRIPT} is not a literal block, `{SCRIPT}: |`, so the \
                         check cannot compare it with the other workflows'. Write it as one (ADR \
                         0095).",
                        number = line.number,
                    )),
                }
            }
            if key == "uses" && unquoted(value).starts_with(IMAGES) {
                found.extend(step(path, &raw, &lines, at, unquoted(value)));
            }
        }
    }
    if let Some((first_path, first_line, first)) = scripts.first() {
        for (path, number, script) in &scripts[1..] {
            if script != first {
                found.push(format!(
                    "{path}:{number}: {SCRIPT} differs from the one at {first_path}:{first_line}. \
                     Every workflow runs the same script (ADR 0095): make them the same, and \
                     change them together."
                ));
            }
        }
    }
    found
}

/// What is wrong with the step whose `uses:`, on line `at`, names `image`,
/// one of ClusterFuzzLite's.
fn step(path: &str, raw: &[&str], lines: &[Line], at: usize, image: &str) -> Vec<String> {
    let uses = lines[at];
    let name = image[IMAGES.len()..]
        .split([':', '@'])
        .next()
        .unwrap_or_default();
    let Some(&(_, entrypoint)) = ENTRYPOINTS.iter().find(|(known, _)| *known == name) else {
        return vec![format!(
            "{path}:{number}: the step runs `{image}`, an image of ClusterFuzzLite whose \
             entrypoint the check does not know. Add its name and the entrypoint that its config \
             names to ENTRYPOINTS, in xtask/src/fuzzing.rs, then give the step {SCRIPT} as the \
             others have it (ADR 0095).",
            number = uses.number,
        )];
    };
    let Some(dash) = step_start(lines, at) else {
        return vec![format!(
            "{path}:{number}: the check cannot find the step that this `uses:` is part of. Write \
             the step as a block mapping, one key a line, under `- `.",
            number = uses.number,
        )];
    };
    let column = key_column(lines[dash]);
    let mut keys = vec![dash];
    keys.extend(keys_at(lines, dash + 1, column));
    let fix = format!(
        "Give the step, at the indentation of its `uses:`:\n\n{snippet}\n\nso that it ends \
         ClusterFuzzLite's listing of the repository's artifacts at its last page. Otherwise the \
         listing may ask for pages past the last until GitHub refuses, which spends the hour's \
         API requests of every run of the repository (ADR 0095).",
        snippet = [
            "with:".to_owned(),
            "  entrypoint: python3".to_owned(),
            "  args: >-".to_owned(),
            format!("    {RUN_SCRIPT}"),
            format!("    {entrypoint}"),
        ]
        .join("\n"),
    );
    let mut found = Vec::new();
    let with = keys
        .iter()
        .find(|&&key| entry(item(lines[key].text)).is_some_and(|(key, _)| key == "with"));
    match with {
        None => found.push(format!(
            "{path}:{number}: the step runs `{image}` with its own entrypoint alone. {fix}",
            number = uses.number,
        )),
        Some(&with) => {
            let inputs = below(lines, with);
            let input = |wanted: &str| {
                inputs.iter().copied().find_map(|at| {
                    entry(lines[at].text)
                        .filter(|(key, _)| *key == wanted)
                        .map(|(_, value)| (at, value))
                })
            };
            if input("entrypoint").is_none_or(|(_, value)| unquoted(value) != "python3") {
                found.push(format!(
                    "{path}:{number}: the step's `with:` does not hold `entrypoint: python3`. \
                     {fix}",
                    number = lines[with].number,
                ));
            }
            let args = input("args").map(|(at, value)| block(raw, &lines[at], value, '>'));
            let wanted = format!("{RUN_SCRIPT} {entrypoint}");
            match args {
                Some(Some(args))
                    if args.split_whitespace().collect::<Vec<_>>().join(" ") == wanted => {}
                Some(None) => found.push(format!(
                    "{path}:{number}: the step's `args` are not a folded block, `args: >-`, which \
                     the check reads. {fix}",
                    number = lines[with].number,
                )),
                _ => found.push(format!(
                    "{path}:{number}: the step's `args` do not run {SCRIPT}, then the image's \
                     entrypoint, {entrypoint}. {fix}",
                    number = lines[with].number,
                )),
            }
        }
    }
    if !defines_script(lines, &keys, dash) {
        found.push(format!(
            "{path}:{number}: neither the step's `env:`, its job's nor the workflow's holds \
             {SCRIPT}, the script that the step must run before the image's entrypoint. Give the \
             job's `env:` the script, `{SCRIPT}: |`, the same as the other workflows' (ADR 0095).",
            number = uses.number,
        ));
    }
    found
}

/// Whether the `env:` of the step whose keys are `keys`, starting on line
/// `dash`, of its job or of the workflow holds the script.
fn defines_script(lines: &[Line], keys: &[usize], dash: usize) -> bool {
    let holds = |mapping: &[usize]| {
        mapping.iter().any(|&at| {
            entry(item(lines[at].text)).is_some_and(|(key, _)| key == "env")
                && below(lines, at)
                    .iter()
                    .any(|&at| entry(lines[at].text).is_some_and(|(key, _)| key == SCRIPT))
        })
    };
    // The step's `env:`; then its job's, the job being what holds the
    // `steps:` that holds the step; then the workflow's.
    let job = parent(lines, dash)
        .filter(|&steps| entry(lines[steps].text).is_some_and(|(key, _)| key == "steps"))
        .and_then(|steps| parent(lines, steps));
    holds(keys)
        || job.is_some_and(|job| holds(&below(lines, job)))
        || holds(&keys_at(
            lines,
            0,
            lines.first().map_or(0, |line| line.indent),
        ))
}

/// A line that holds more than blanks and a comment: its number, from 1,
/// its indentation, and its text, without either.
#[derive(Debug, Clone, Copy)]
struct Line<'a> {
    number: usize,
    indent: usize,
    text: &'a str,
}

fn significant<'a>(raw: &[&'a str]) -> Vec<Line<'a>> {
    raw.iter()
        .enumerate()
        .filter_map(|(at, line)| {
            let unindented = line.trim_start_matches(' ');
            let text = workflows::uncommented(unindented).trim_end();
            (!text.is_empty()).then_some(Line {
                number: at + 1,
                indent: line.len() - unindented.len(),
                text,
            })
        })
        .collect()
}

/// `text` without the `- ` that starts an item of a list, and the blanks
/// after it.
fn item(text: &str) -> &str {
    text.strip_prefix('-')
        .filter(|rest| rest.starts_with(' '))
        .map_or(text, str::trim_start)
}

/// Where the keys of the mapping that starts on `line` are: after its `- `,
/// if it starts an item.
fn key_column(line: Line) -> usize {
    line.indent + (line.text.len() - item(line.text).len())
}

/// The key of `text`, a line of a block mapping, and what follows its
/// colon, if the key is a plain name, as the workflows write theirs.
fn entry(text: &str) -> Option<(&str, &str)> {
    let (key, value) = match text.split_once(": ") {
        Some((key, value)) => (key, value.trim()),
        None => (text.strip_suffix(':')?, ""),
    };
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'));
    plain.then_some((key, value))
}

/// `value` without the quotes around it, if it is in quotes with none
/// inside.
fn unquoted(value: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(inner) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
            .filter(|inner| !inner.contains(quote))
        {
            return inner;
        }
    }
    value
}

/// The keys at `column` of the mapping that goes on from line `from`, up to
/// the first line less indented.
fn keys_at(lines: &[Line], from: usize, column: usize) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .skip(from)
        .take_while(|(_, line)| line.indent >= column)
        .filter(|(_, line)| line.indent == column)
        .map(|(at, _)| at)
        .collect()
}

/// The keys of the block mapping that is the value of the key on line
/// `at`: the lines below it, as far as they are indented further, at the
/// indentation of the first.
fn below(lines: &[Line], at: usize) -> Vec<usize> {
    let column = key_column(lines[at]);
    match lines.get(at + 1) {
        Some(next) if next.indent > column => keys_at(lines, at + 1, next.indent),
        _ => Vec::new(),
    }
}

/// The line of the key whose value holds line `at`: the first line above
/// it that is less indented.
fn parent(lines: &[Line], at: usize) -> Option<usize> {
    (0..at)
        .rev()
        .find(|&above| lines[above].indent < lines[at].indent)
}

/// The line that starts the item of a list, `- …`, that holds the key on
/// line `at`: that line itself, or the first line above it that is less
/// indented, if it starts an item whose keys are where this one is.
fn step_start(lines: &[Line], at: usize) -> Option<usize> {
    if item(lines[at].text).len() < lines[at].text.len() {
        return Some(at);
    }
    parent(lines, at).filter(|&dash| {
        item(lines[dash].text).len() < lines[dash].text.len()
            && key_column(lines[dash]) == lines[at].indent
    })
}

/// The text of the block scalar that is `value`, on `line`, if it starts
/// with `style`, `|` (literal) or `>` (folded): the lines below it that are
/// blank or indented further than the key, without the indentation of the
/// first, and without the blank lines at its end.
fn block(raw: &[&str], line: &Line, value: &str, style: char) -> Option<String> {
    let header = value.strip_prefix(style)?;
    if !header.is_empty() && !matches!(header, "-" | "+") {
        return None;
    }
    let column = key_column(*line);
    let body: Vec<&str> = raw[line.number..]
        .iter()
        .copied()
        .take_while(|text| {
            text.trim().is_empty() || text.len() - text.trim_start_matches(' ').len() > column
        })
        .collect();
    let indent = body
        .iter()
        .find(|text| !text.trim().is_empty())
        .map_or(0, |text| text.len() - text.trim_start_matches(' ').len());
    let mut text: Vec<&str> = body
        .iter()
        .map(|text| text.get(indent..).unwrap_or_default().trim_end())
        .collect();
    while text.last().is_some_and(|text| text.is_empty()) {
        text.pop();
    }
    Some(text.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUILD: &str = "/opt/oss-fuzz/infra/cifuzz/build_fuzzers_entrypoint.py";
    const RUN: &str = "/opt/oss-fuzz/infra/cifuzz/run_fuzzers_entrypoint.py";

    /// A step that runs ClusterFuzzLite's image `name` with the script and
    /// `entrypoint`, as an item of a job's `steps:`.
    fn fuzz_step(name: &str, entrypoint: &str) -> String {
        let digest = "a".repeat(64);
        [
            "      - name: Fuzz".to_owned(),
            format!("        uses: {IMAGES}{name}:v1@sha256:{digest}"),
            "        with:".to_owned(),
            "          entrypoint: python3".to_owned(),
            "          args: >-".to_owned(),
            format!("            {RUN_SCRIPT}"),
            format!("            {entrypoint}"),
            "        env:".to_owned(),
            "          MODE: batch".to_owned(),
            String::new(),
        ]
        .join("\n")
    }

    /// A workflow that holds the script in its `env:`, on line 4, and a job
    /// whose `steps` start on line 15, after a checkout.
    fn workflow(steps: &str) -> String {
        let commit = "b".repeat(40);
        format!(
            "name: Fuzzing\non: push\nenv:\n  STOP_AT_THE_LAST_PAGE: |\n    import os\n\n    \
             print(\"ends\")\njobs:\n  fuzz:\n    runs-on: ubuntu-latest\n    steps:\n      - \
             uses: actions/checkout@{commit}\n        with:\n          persist-credentials: \
             false\n{steps}"
        )
    }

    fn check_one(text: &str) -> Vec<String> {
        problems(&[(".github/workflows/fuzz.yml".to_owned(), text.to_owned())])
    }

    #[test]
    fn a_step_that_runs_the_script_then_its_images_entrypoint_passes() {
        let text = workflow(&(fuzz_step("build-fuzzers", BUILD) + &fuzz_step("run-fuzzers", RUN)));
        assert_eq!(check_one(&text), Vec::<String>::new());
    }

    #[test]
    fn the_script_may_be_in_the_jobs_env_or_the_steps() {
        let in_job = format!(
            "on: push\njobs:\n  fuzz:\n    env:\n      STOP_AT_THE_LAST_PAGE: |\n        import \
             os\n    steps:\n{}",
            fuzz_step("build-fuzzers", BUILD),
        );
        assert_eq!(check_one(&in_job), Vec::<String>::new(), "{in_job}");
        let in_step = format!(
            "on: push\njobs:\n  fuzz:\n    steps:\n{}          STOP_AT_THE_LAST_PAGE: |\n            \
             import os\n",
            fuzz_step("build-fuzzers", BUILD),
        );
        assert_eq!(check_one(&in_step), Vec::<String>::new(), "{in_step}");
    }

    #[test]
    fn a_step_whose_item_starts_with_uses_is_read_whole() {
        let text = workflow(
            &fuzz_step("run-fuzzers", RUN)
                .replace("      - name: Fuzz\n        uses:", "      - uses:"),
        );
        assert_eq!(check_one(&text), Vec::<String>::new(), "{text}");
    }

    #[test]
    fn a_step_without_the_script_is_refused_with_the_lines_to_add() {
        let digest = "a".repeat(64);
        let text = workflow(&format!(
            "      - name: Fuzz\n        uses: {IMAGES}build-fuzzers:v1@sha256:{digest}\n        \
             env:\n          BAD_BUILD_CHECK: 'true'\n"
        ));
        let found = check_one(&text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(&format!(
                ".github/workflows/fuzz.yml:16: the step runs `{IMAGES}build-fuzzers:v1@sha256:\
                 {digest}` with its own entrypoint alone. Give the step"
            )),
            "{found:?}"
        );
        assert!(
            found[0].contains(&format!(
                "with:\n  entrypoint: python3\n  args: >-\n    {RUN_SCRIPT}\n    {BUILD}\n\n"
            )),
            "{found:?}"
        );
        assert!(found[0].ends_with("(ADR 0095)."), "{found:?}");
    }

    #[test]
    fn a_step_that_runs_another_entrypoint_or_program_is_refused() {
        let other = check_one(&workflow(&fuzz_step("build-fuzzers", RUN)));
        assert_eq!(other.len(), 1, "{other:?}");
        assert!(
            other[0].starts_with(&format!(
                ".github/workflows/fuzz.yml:17: the step's `args` do not run \
                 STOP_AT_THE_LAST_PAGE, then the image's entrypoint, {BUILD}."
            )),
            "{other:?}"
        );

        let shell = check_one(&workflow(
            &fuzz_step("run-fuzzers", RUN).replace("entrypoint: python3", "entrypoint: /bin/sh"),
        ));
        assert_eq!(shell.len(), 1, "{shell:?}");
        assert!(
            shell[0].starts_with(
                ".github/workflows/fuzz.yml:17: the step's `with:` does not hold `entrypoint: \
                 python3`."
            ),
            "{shell:?}"
        );

        let literal = check_one(&workflow(
            &fuzz_step("run-fuzzers", RUN).replace("args: >-", "args: |"),
        ));
        assert_eq!(literal.len(), 1, "{literal:?}");
        assert!(
            literal[0].contains("the step's `args` are not a folded block, `args: >-`"),
            "{literal:?}"
        );
    }

    #[test]
    fn a_step_whose_job_and_workflow_lack_the_script_is_refused() {
        let text = workflow(&fuzz_step("build-fuzzers", BUILD)).replace(
            "  STOP_AT_THE_LAST_PAGE: |\n    import os\n\n    print(\"ends\")\n",
            "  MODE: batch\n",
        );
        let found = check_one(&text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(
                ".github/workflows/fuzz.yml:13: neither the step's `env:`, its job's nor the \
                 workflow's holds STOP_AT_THE_LAST_PAGE, the script that the step must run"
            ),
            "{found:?}"
        );
    }

    #[test]
    fn an_image_of_clusterfuzzlite_the_check_does_not_know_is_refused() {
        let found = check_one(&workflow(&fuzz_step("coverage", BUILD)));
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0]
                .contains("an image of ClusterFuzzLite whose entrypoint the check does not know"),
            "{found:?}"
        );
    }

    #[test]
    fn other_images_actions_and_scripts_are_left_alone() {
        let digest = "a".repeat(64);
        let commit = "b".repeat(40);
        let text = format!(
            "on: push\njobs:\n  a:\n    steps:\n      - uses: docker://alpine@sha256:{digest}\n      \
             - uses: actions/checkout@{commit}\n        with:\n          entrypoint: x\n      - \
             run: |\n          echo 'uses: {IMAGES}run-fuzzers'\n"
        );
        assert_eq!(check_one(&text), Vec::<String>::new());
    }

    #[test]
    fn every_workflow_holds_the_same_script() {
        let one = workflow(&fuzz_step("build-fuzzers", BUILD));
        let other = one.replace("print(\"ends\")", "print(\"stops\")");
        let found = problems(&[
            (".github/workflows/a.yml".to_owned(), one.clone()),
            (".github/workflows/b.yml".to_owned(), other),
        ]);
        assert_eq!(
            found,
            vec![
                ".github/workflows/b.yml:4: STOP_AT_THE_LAST_PAGE differs from the one at \
                 .github/workflows/a.yml:4. Every workflow runs the same script (ADR 0095): make \
                 them the same, and change them together."
                    .to_owned()
            ]
        );
        let same = problems(&[
            (".github/workflows/a.yml".to_owned(), one.clone()),
            (".github/workflows/b.yml".to_owned(), one),
        ]);
        assert_eq!(same, Vec::<String>::new());
    }

    #[test]
    fn a_script_that_is_not_a_literal_block_is_refused() {
        let text = workflow(&fuzz_step("build-fuzzers", BUILD)).replace(
            "  STOP_AT_THE_LAST_PAGE: |\n    import os\n\n    print(\"ends\")\n",
            "  STOP_AT_THE_LAST_PAGE: \"import os\"\n",
        );
        let found = check_one(&text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(
                ".github/workflows/fuzz.yml:4: STOP_AT_THE_LAST_PAGE is not a literal block"
            ),
            "{found:?}"
        );
    }
}
