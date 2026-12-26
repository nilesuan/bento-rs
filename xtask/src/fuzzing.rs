//! What the steps that run ClusterFuzzLite's images are given. Those images
//! build and run code of the commit that the workflow was started for, and
//! ask GitHub for what earlier runs kept, unless they run on the platform
//! [`STANDALONE`], where they ask GitHub for nothing. So:
//!
//! - **A step that may run a change nobody has reviewed gets no token**
//!   ([ADR 0141](../../docs/adr/0141-let-no-pull-request-choose-its-checks-or-get-a-token.md)):
//!   code of a pull request could read it. That is every step but those of a
//!   workflow that starts only on its schedule or by hand, [`REVIEWED`].
//! - **A step that asks GitHub runs the script that [`SCRIPT`] holds** before
//!   the image's own entrypoint, and every workflow holds the same script
//!   ([ADR 0095](../../docs/adr/0095-end-clusterfuzzlites-listing-of-artifacts-at-the-last-page.md)).
//!   ClusterFuzzLite finds an artifact, such as a fuzz target's corpus, by
//!   listing every artifact of the repository, 100 a page, and it stops only
//!   once it has seen as many as its first page counted. When the list
//!   changes while it reads, it asks for empty pages until GitHub refuses,
//!   and by then it has spent the hour's API requests of every run of the
//!   repository. The script ends that loop at a page with no items.
//!
//! The check reads the workflows line by line, in the block style that
//! [`crate::workflows`] requires where a job or a step may be: one key a
//! line. It looks at each step whose `uses:` names an image under
//! [`IMAGES`], and refuses ClusterFuzzLite's own [`ACTIONS`], since what they
//! give an image does not show in the workflow.
//!
//! A token is any `secret` or `token` in the step's `with:`, or in the `env:`
//! of the step, of its job or of the workflow, whatever the word around it.
//! All of the `github` context holds one too, and an alias may. What an
//! earlier step of the job writes to `$GITHUB_ENV`, or runs an image with
//! itself, the check does not see: that is left to review.
//!
//! The script is run when the step's `with:` holds `entrypoint: python3`, and
//! `args:`, a folded block, that run the script and then the image's
//! entrypoint, which [`ENTRYPOINTS`] names; and when one of those `env:`
//! holds the script. The script is a literal block, `|`, the same wherever a
//! workflow holds it.

use std::{fs, path::Path};

use crate::workflows::{self, WORKFLOWS};

/// The images of ClusterFuzzLite, as a step's `uses:` names them.
pub const IMAGES: &str = "docker://gcr.io/oss-fuzz-base/clusterfuzzlite-";

/// ClusterFuzzLite's own actions, as a step's `uses:` names them, in lower
/// case. Each runs one of the images.
pub const ACTIONS: &str = "google/clusterfuzzlite/";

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

/// The variable of the environment that names ClusterFuzzLite's platform:
/// GitHub, unless it says otherwise.
pub const PLATFORM: &str = "CFL_PLATFORM";

/// The platform on which ClusterFuzzLite reads a checkout and a folder, and
/// asks GitHub for nothing.
pub const STANDALONE: &str = "standalone";

/// The events that start a workflow on what was reviewed: the default branch,
/// on a schedule, or what someone who may push chose by hand.
pub const REVIEWED: &[&str] = &["schedule", "workflow_dispatch"];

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
    problems(&read(root))
}

/// Each workflow under `root` that is a file the check can read: its path,
/// relative to the root, and its text, in the order of their paths.
pub(crate) fn read(root: &Path) -> Vec<(String, String)> {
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
    files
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
        let reviewed = runs_what_was_reviewed(&lines);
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
                found.extend(step(path, &raw, &lines, at, unquoted(value), reviewed));
            }
            if key == "uses" && unquoted(value).to_ascii_lowercase().starts_with(ACTIONS) {
                found.push(format!(
                    "{path}:{number}: the step runs `{action}`, an action of ClusterFuzzLite's. \
                     It runs an image by a tag, which can move, and what it gives that image, \
                     such as the job's token, does not show here. Run the image itself, by its \
                     digest, as the Fuzzing job of pull-request.yml does (ADR 0141).",
                    number = line.number,
                    action = unquoted(value),
                ));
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
/// one of ClusterFuzzLite's. `reviewed` says whether its workflow runs only
/// what was reviewed.
fn step(
    path: &str,
    raw: &[&str],
    lines: &[Line],
    at: usize,
    image: &str,
    reviewed: bool,
) -> Vec<String> {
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
    let with = key(lines, &keys, "with");
    let environments = environments(lines, &keys, dash);
    let mut found = Vec::new();
    if !reviewed
        && let Some((line, given)) = with
            .iter()
            .chain(&environments)
            .find_map(|&mapping| token(raw, lines, mapping))
    {
        found.push(format!(
            "{path}:{number}: the step runs `{image}`, which builds or runs the code that the \
             workflow was started for, and line {line} gives it {given}. The workflow starts on \
             more than {events}, so that code may be a pull request's, which nobody has reviewed. \
             Take that out of the step's `with:` and out of the step's, the job's and the \
             workflow's `env:`, and set `{PLATFORM}: {STANDALONE}`, with which ClusterFuzzLite \
             asks GitHub for nothing, as the Fuzzing job of pull-request.yml does (ADR 0141).",
            number = uses.number,
            events = REVIEWED
                .iter()
                .map(|event| format!("`{event}`"))
                .collect::<Vec<_>>()
                .join(" and "),
        ));
    }
    if variable(lines, &environments, PLATFORM) == Some(STANDALONE) {
        return found;
    }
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
    match with {
        None => found.push(format!(
            "{path}:{number}: the step runs `{image}` with its own entrypoint alone. {fix}",
            number = uses.number,
        )),
        Some(with) => {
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
    if variable(lines, &environments, SCRIPT).is_none() {
        found.push(format!(
            "{path}:{number}: neither the step's `env:`, its job's nor the workflow's holds \
             {SCRIPT}, the script that the step must run before the image's entrypoint. Give the \
             job's `env:` the script, `{SCRIPT}: |`, the same as the other workflows' (ADR 0095).",
            number = uses.number,
        ));
    }
    found
}

/// Whether the workflow starts only on the events of [`REVIEWED`]. One whose
/// events the check cannot read does not.
fn runs_what_was_reviewed(lines: &[Line]) -> bool {
    let Some(on) = key(
        lines,
        &keys_at(lines, 0, lines.first().map_or(0, |line| line.indent)),
        "on",
    ) else {
        return false;
    };
    let (_, inline) = entry(lines[on].text).unwrap_or_default();
    let events: Vec<&str> = if inline.is_empty() {
        below(lines, on)
            .iter()
            .map(|&at| item(lines[at].text))
            .map(|text| entry(text).map_or(text, |(event, _)| event))
            .collect()
    } else {
        // One event, or a list that ends on its line.
        match inline.strip_prefix('[').map(|list| list.strip_suffix(']')) {
            None => vec![inline],
            Some(list) => list
                .into_iter()
                .flat_map(|list| list.split(','))
                .map(str::trim)
                .collect(),
        }
    };
    !events.is_empty()
        && events
            .iter()
            .all(|event| REVIEWED.contains(&unquoted(event)))
}

/// The line of the key `name`, if it is one of the keys on the lines `keys`.
fn key(lines: &[Line], keys: &[usize], name: &str) -> Option<usize> {
    keys.iter()
        .copied()
        .find(|&at| entry(item(lines[at].text)).is_some_and(|(key, _)| key == name))
}

/// The lines of the `env:` keys whose variables the step gets, whose keys
/// are `keys` and which starts on line `dash`: its own, then its job's, then
/// the workflow's. The first that sets a variable wins.
fn environments(lines: &[Line], keys: &[usize], dash: usize) -> Vec<usize> {
    // The job is what holds the `steps:` that holds the step.
    let job = parent(lines, dash)
        .filter(|&steps| entry(lines[steps].text).is_some_and(|(key, _)| key == "steps"))
        .and_then(|steps| parent(lines, steps))
        .map(|job| below(lines, job))
        .unwrap_or_default();
    let workflow = keys_at(lines, 0, lines.first().map_or(0, |line| line.indent));
    [keys, &job, &workflow]
        .into_iter()
        .filter_map(|mapping| key(lines, mapping, "env"))
        .collect()
}

/// The value of the variable `name`, as the first of `environments` that
/// sets it has it.
fn variable<'a>(lines: &[Line<'a>], environments: &[usize], name: &str) -> Option<&'a str> {
    environments.iter().find_map(|&env| {
        below(lines, env)
            .into_iter()
            .filter_map(|at| entry(lines[at].text))
            .find(|(key, _)| *key == name)
            .map(|(_, value)| unquoted(value))
    })
}

/// The number of the first line, in the value of the key on line `at`, that
/// gives a token, or what may hold one; and which of them it gives. A token is
/// what the line calls a secret or a token, in a name, an expression or a
/// script.
fn token(raw: &[&str], lines: &[Line], at: usize) -> Option<(usize, &'static str)> {
    let column = key_column(lines[at]);
    let first = lines[at].number;
    let next = lines[at + 1..]
        .iter()
        .find(|line| line.indent <= column)
        .map_or(raw.len() + 1, |line| line.number);
    // Whether the lines so far leave an expression open: `${{ … }}`.
    let mut open = false;
    (first..next)
        .zip(&raw[first - 1..])
        .find_map(|(number, line)| {
            // In a script, or in quotes, a `#` starts no comment. So what
            // follows one counts if it holds an expression.
            let text = if open || line.contains("${{") {
                line
            } else {
                workflows::uncommented(line)
            }
            .to_ascii_lowercase();
            let (starts, ends) = (text.rfind("${{"), text.rfind("}}"));
            let in_an_expression = open || starts.is_some();
            if starts.or(ends).is_some() {
                open = starts > ends;
            }
            if text.contains("secret") || text.contains("token") {
                Some((number, "a token"))
            } else if in_an_expression && names_all_of_github(&text) {
                Some((number, "all of `github`, which holds the job's token"))
            } else if text
                .split_once(": ")
                .is_some_and(|(_, value)| value.trim_start().starts_with('*'))
            {
                Some((number, "an alias, `*`, which may hold a token"))
            } else {
                None
            }
        })
}

/// Whether `text`, a line of an expression in lower case, holds the context
/// `github` with no `.<name>` after it: all of it, or an index into it, which
/// the check does not follow.
fn names_all_of_github(text: &str) -> bool {
    const GITHUB: &str = "github";
    // Of a longer name, an address or a path.
    let more = |character: char| {
        character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.' | '/')
    };
    text.match_indices(GITHUB).any(|(at, _)| {
        let after = &text[at + GITHUB.len()..];
        let one_name = after
            .trim_start()
            .strip_prefix('.')
            .is_some_and(|name| name.trim_start().starts_with(more));
        !(text[..at].ends_with(more)
            || after.starts_with(|next| next != '.' && more(next))
            || one_name)
    })
}

/// A line that holds more than blanks and a comment: its number, from 1,
/// its indentation, and its text, without either.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line<'a> {
    pub(crate) number: usize,
    pub(crate) indent: usize,
    pub(crate) text: &'a str,
}

pub(crate) fn significant<'a>(raw: &[&'a str]) -> Vec<Line<'a>> {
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
pub(crate) fn item(text: &str) -> &str {
    text.strip_prefix('-')
        .filter(|rest| rest.starts_with(' '))
        .map_or(text, str::trim_start)
}

/// Where the keys of the mapping that starts on `line` are: after its `- `,
/// if it starts an item.
pub(crate) fn key_column(line: Line) -> usize {
    line.indent + (line.text.len() - item(line.text).len())
}

/// Whether `line` starts an item of a list: `- …`.
fn starts_an_item(line: Line) -> bool {
    item(line.text).len() < line.text.len()
}

/// The key of `text`, a line of a block mapping, and what follows its
/// colon, if the key is a plain name, in quotes or not.
pub(crate) fn entry(text: &str) -> Option<(&str, &str)> {
    let (key, value) = match text.split_once(": ") {
        Some((key, value)) => (key, value.trim()),
        None => (text.strip_suffix(':')?, ""),
    };
    let key = unquoted(key.trim_end());
    let plain = !key.is_empty()
        && key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'));
    plain.then_some((key, value))
}

/// `value` without the quotes around it, if it is in quotes with none
/// inside.
pub(crate) fn unquoted(value: &str) -> &str {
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
pub(crate) fn keys_at(lines: &[Line], from: usize, column: usize) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .skip(from)
        .take_while(|(_, line)| line.indent >= column)
        .filter(|(_, line)| line.indent == column)
        .map(|(at, _)| at)
        .collect()
}

/// The keys of the block mapping, or the items of the list, that is the
/// value of the key on line `at`: the lines below it, as far as they are
/// indented further, at the indentation of the first. A list among the keys
/// may be no further indented than they are: its items are none of them.
fn below(lines: &[Line], at: usize) -> Vec<usize> {
    let column = key_column(lines[at]);
    match lines.get(at + 1) {
        Some(&next) if next.indent > column => keys_at(lines, at + 1, next.indent)
            .into_iter()
            .filter(|&at| starts_an_item(lines[at]) == starts_an_item(next))
            .collect(),
        _ => Vec::new(),
    }
}

/// The line of the key whose value holds line `at`: the first line above
/// it that is less indented, or, for an item of a list, as far and no item.
fn parent(lines: &[Line], at: usize) -> Option<usize> {
    let line = lines[at];
    (0..at).rev().find(|&above| {
        let above = lines[above];
        above.indent < line.indent
            || (above.indent == line.indent && starts_an_item(line) && !starts_an_item(above))
    })
}

/// The line that starts the item of a list, `- …`, that holds the key on
/// line `at`: that line itself, or the first line above it that is less
/// indented, if it starts an item whose keys are where this one is.
pub(crate) fn step_start(lines: &[Line], at: usize) -> Option<usize> {
    if starts_an_item(lines[at]) {
        return Some(at);
    }
    parent(lines, at)
        .filter(|&dash| starts_an_item(lines[dash]) && key_column(lines[dash]) == lines[at].indent)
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
    fn the_workflows_under_the_root_are_checked() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let workflows = root.path().join(WORKFLOWS);
        fs::create_dir_all(&workflows).expect("the folders");
        let text = workflow(&fuzz_step("build-fuzzers", RUN));
        fs::write(workflows.join("fuzz.yml"), text).expect("a workflow");

        let found = check(root.path());
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(".github/workflows/fuzz.yml:17: the step's `args` do not run "),
            "{found:?}"
        );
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

    /// A workflow that starts on `on`, whose job's `env:` holds `variables`
    /// and whose step runs one of the images with its own entrypoint.
    fn pull_request(on: &str, variables: &str) -> String {
        let digest = "a".repeat(64);
        format!(
            "{on}\njobs:\n  fuzz:\n    env:\n      SANITIZER: address\n{variables}    steps:\n      \
             - name: Fuzz\n        uses: {IMAGES}run-fuzzers:v1@sha256:{digest}\n        env:\n          \
             MODE: code-change\n"
        )
    }

    #[test]
    fn a_step_that_asks_github_for_nothing_needs_no_script() {
        let text = pull_request("on: pull_request", "      CFL_PLATFORM: standalone\n");
        assert_eq!(check_one(&text), Vec::<String>::new(), "{text}");
        // The step's own platform is the one it runs on.
        let github = text.replace(
            "MODE: code-change",
            "MODE: code-change\n          CFL_PLATFORM: github",
        );
        let found = check_one(&github);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].contains("with its own entrypoint alone"),
            "{found:?}"
        );
    }

    #[test]
    fn a_step_that_may_run_a_pull_requests_code_gets_no_token() {
        let job = "      CFL_PLATFORM: standalone\n";
        let clean = pull_request("on: pull_request", job);
        for (gives, with_token) in [
            (
                "secrets.GITHUB_TOKEN",
                pull_request(
                    "on: pull_request",
                    &format!("      GITHUB_TOKEN: ${{{{ secrets.GITHUB_TOKEN }}}}\n{job}"),
                ),
            ),
            (
                "github['TOKEN']",
                clean.clone() + "          GH: ${{ github['TOKEN'] }}\n",
            ),
            (
                "secrets.KEY",
                clean.clone() + "          KEY: >-\n            ${{ secrets.KEY }}\n",
            ),
            (
                "API_TOKEN",
                clean.replace("jobs:\n", "env:\n  API_TOKEN: written here\njobs:\n"),
            ),
            (
                "github.token",
                clean.replace(
                    "        env:\n          MODE",
                    "        with:\n          args: ${{ github.token }}\n        env:\n          MODE",
                ),
            ),
        ] {
            let line = 1 + with_token
                .lines()
                .position(|line| line.contains(gives))
                .expect("the line that gives it");
            let found = check_one(&with_token);
            assert_eq!(found.len(), 1, "{with_token}\n{found:?}");
            assert!(
                found[0].contains(&format!(
                    "builds or runs the code that the workflow was started for, and line {line} \
                     gives it a token. The workflow starts on more than `schedule` and \
                     `workflow_dispatch`"
                )),
                "{with_token}\n{found:?}"
            );
        }
    }

    /// The same workflow in other forms that YAML allows.
    #[test]
    fn a_token_is_seen_however_the_workflow_is_written() {
        let clean = pull_request("on: pull_request", "      CFL_PLATFORM: standalone\n");
        let given = clean.replace(
            "      SANITIZER: address\n",
            "      GITHUB: ${{ github.token }}\n",
        );
        // The steps as far indented as `steps:`, after one whose first key is
        // `env:`, which is not the job's: that one comes after the steps.
        let unindented = |text: &str| {
            let (above, job) = text.split_once("    env:\n").expect("the job's");
            let (variables, steps) = job.split_once("    steps:\n").expect("the steps");
            let steps: String = steps
                .lines()
                .map(|line| format!("{}\n", line.strip_prefix("  ").expect("indented")))
                .collect();
            format!(
                "{above}    steps:\n    - env:\n        TOKEN: x\n      run: make\n{steps}    \
                 env:\n{variables}"
            )
        };
        let quoted = |text: &str| {
            text.replace("    env:\n      ", "    \"env\":\n      ")
                .replace("        uses: ", "        'uses' : ")
        };
        for (written, given) in [
            (clean.clone(), given.clone()),
            (unindented(&clean), unindented(&given)),
            (quoted(&clean), quoted(&given)),
            // Another step of the job may have one.
            (
                clean.clone() + "      - env:\n          TOKEN: x\n        run: make\n",
                given.clone() + "      - env:\n          TOKEN: x\n        run: make\n",
            ),
            // A `#` starts a comment, but not in a block scalar, nor in quotes.
            (
                clean.clone() + "          # No token.\n",
                clean.clone() + "          SETTINGS: |\n            # ${{ secrets.KEY }}\n",
            ),
            (
                clean.clone() + "          SETTINGS: &all |\n            # No token.\n",
                clean.clone() + "          SETTINGS: &all |\n            # ${{ secrets.KEY }}\n",
            ),
            (
                clean.clone() + "          A.B: \"one\n            # ${{ github.ref }}\"\n",
                clean.clone() + "          A.B: \"one\n            # ${{ github.token }}\"\n",
            ),
            (
                clean.clone()
                    + "          SETTINGS: !!str |\n            ${{\n            # github.ref }}\n",
                clean.clone()
                    + "          SETTINGS: !!str |\n            ${{\n            # github.token }}\n",
            ),
        ] {
            assert_eq!(check_one(&written), Vec::<String>::new(), "{written}");
            let found = check_one(&given);
            assert_eq!(found.len(), 1, "{given}\n{found:?}");
            assert!(found[0].contains("gives it a token."), "{given}\n{found:?}");
        }
    }

    #[test]
    fn an_alias_that_may_hold_a_token_is_refused_there() {
        let clean = pull_request("on: pull_request", "      CFL_PLATFORM: standalone\n");
        let step = "        env:\n          MODE: code-change\n";
        for aliased in [
            "        env: *shared\n",
            "        env:\n          <<: *shared\n",
            "        env:\n          MODE: *mode\n",
        ] {
            let text = clean.replace(step, aliased);
            let found = check_one(&text);
            assert_eq!(found.len(), 1, "{text}\n{found:?}");
            assert!(
                found[0].contains("gives it an alias, `*`, which may hold a token."),
                "{text}\n{found:?}"
            );
        }
    }

    #[test]
    fn all_of_github_holds_the_token_and_one_name_of_it_does_not() {
        let clean = pull_request("on: pull_request", "      CFL_PLATFORM: standalone\n");
        let with = |value: &str| clean.clone() + "          GIVEN: " + value + "\n";
        for all in [
            "${{ toJSON(github) }}",
            "${{ toJson( GitHub ) }}",
            "${{ join(github.*, ' ') }}",
            "${{ github[format('to{0}en', 'k')] }}",
            "${{ github.sha }} ${{ tojson(github)}}",
            "${{ github }}",
            ">-\n            ${{ toJSON(\n            github\n            ) }}",
            ">-\n            ${{ github.sha }}\n            ${{ toJSON(github) }}",
        ] {
            let text = with(all);
            let found = check_one(&text);
            assert_eq!(found.len(), 1, "{text}\n{found:?}");
            assert!(
                found[0].contains("gives it all of `github`, which holds the job's token."),
                "{text}\n{found:?}"
            );
        }
        for one in [
            "github",
            "'github'",
            "${{ github.sha }}",
            "${{ github . sha }}",
            "${{ github.event.pull_request.head.sha || github.sha }}",
            "https://github.com/${{ github.repository }}",
            "https://api.github.com/x",
            "/github/workspace",
            "Runs on GitHub, all of it",
            ">-\n            ${{ github.sha }}\n            GitHub's own",
            "${{ vars.GITHUB_URL }}/github/x",
        ] {
            let text = with(one);
            assert_eq!(check_one(&text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn an_action_of_clusterfuzzlites_is_refused() {
        let commit = "c".repeat(40);
        for action in [
            format!("google/clusterfuzzlite/actions/run_fuzzers@{commit}"),
            "Google/ClusterFuzzLite/actions/build_fuzzers@v1".to_owned(),
        ] {
            // Whatever starts the workflow: the image's tag can move.
            for on in ["push", "schedule"] {
                let text = format!(
                    "on: {on}\njobs:\n  a:\n    steps:\n      - uses: \"{action}\"\n        \
                     with:\n          language: rust\n"
                );
                let found = check_one(&text);
                assert_eq!(found.len(), 1, "{text}\n{found:?}");
                assert!(
                    found[0].starts_with(&format!(
                        ".github/workflows/fuzz.yml:5: the step runs `{action}`, an action of \
                         ClusterFuzzLite's."
                    )),
                    "{text}\n{found:?}"
                );
            }
        }
    }

    #[test]
    fn a_token_is_for_the_schedule_and_for_runs_by_hand() {
        let token = "      TOKEN: x\n      CFL_PLATFORM: standalone\n";
        for reviewed in [
            "on: schedule",
            "on: [schedule, \"workflow_dispatch\"]",
            "on:\n  schedule:\n    - cron: \"17 3 * * *\"\n  workflow_dispatch:\n    inputs:\n      \
             mode:\n        type: string",
            "on:\n  - workflow_dispatch",
            "\"on\": schedule",
        ] {
            let text = pull_request(reviewed, token);
            assert_eq!(check_one(&text), Vec::<String>::new(), "{text}");
        }
        for any in [
            "on: push",
            "on: [schedule, pull_request]",
            "on:\n  schedule:\n    - cron: \"17 3 * * *\"\n  workflow_call:",
            "on:\n  - schedule\n  - pull_request_target",
            // What the check cannot read may be anything.
            "on: [schedule\n  , pull_request]",
            "on: *events",
            "on:\n- schedule",
            "on:",
        ] {
            let text = pull_request(any, token);
            assert_eq!(check_one(&text).len(), 1, "{text}");
        }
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
