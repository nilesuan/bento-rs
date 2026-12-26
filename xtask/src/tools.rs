//! The tools that the workflows install with `taiki-e/install-action`: the
//! release's binary, checked against the hash that the action's manifest
//! holds for that version, and nothing else
//! ([ADR 0156](../../docs/adr/0156-let-install-action-fall-back-to-nothing.md)).
//!
//! Where its manifest, at the commit that a step names, holds no hash for
//! the version, the action falls back to cargo-binstall, unless the step
//! sets `fallback: none`: cargo-binstall fetches or builds the tool, which
//! no hash of the manifest checks, and the job still passes. And its
//! `checksum` input, `true` unless a step sets it, can turn off its check of
//! the hash. So each step that runs the action sets `fallback: none`, and
//! `checksum` to nothing but `true`.
//!
//! The check reads the workflows line by line, as [`crate::fuzzing`] does.
//! It refuses, and reads no further, a file with a line that holds white
//! space other than spaces and tabs, such as a no-break space, which YAML
//! reads as part of a name or a value; a control character other than a
//! tab, such as a NUL, which YamlDotNet 16.3.0 skips where a token may start
//! and takes for the end of a comment, and other YAML readers refuse; or a
//! byte order mark after the file's start, which some skip at the start of
//! a line: YAML readers may read those otherwise than the
//! check does. It skips the lines of each block scalar, such as a `run: |`
//! script, which are text: those after a key or a `- ` whose `|` or `>` is
//! on its line, whatever anchors and tags, `&name` and `!name`, come before
//! it. It reads a key after its anchors, plain or in quotes, and `uses:` and
//! `with:` in any case. It looks at each step whose `uses:` names the
//! action, [`ACTION`], in any case, and refuses what it does not read rather
//! than guess:
//!
//! - any other line that names the action; a `uses:` whose value may name
//!   it but is not a scalar on its line, plain or in quotes, such as an
//!   alias, a tag or an escape; and a `uses:` after a tag, unless it names
//!   another action;
//! - in such a step, a line that is not such a key, a second `with:`, and a
//!   `with:` that is not a block mapping of one input a line, such as one in
//!   flow style or an alias;
//! - a `fallback` or a `checksum` whose value goes on to the next line, or
//!   whose name is not in lower case, as the action declares it: the check
//!   does not rely on how GitHub matches the names of inputs.
//!
//! What an `env:` gives the action is left to review.

use std::path::Path;

use crate::fuzzing::{self, Line};

/// The action, as a step's `uses:` names it before its `@`, in lower case.
pub const ACTION: &str = "taiki-e/install-action";

/// Checks the workflows under `root`. Returns one message per problem; each
/// names the file and the line, and says how to fix it.
///
/// It reads each file that [`crate::workflows::check`] reads, and leaves to
/// that check what cannot be read.
pub fn check(root: &Path) -> Vec<String> {
    problems(&fuzzing::read(root))
}

/// What is wrong with the workflows `files`, each a path, relative to the
/// root, and its text.
pub fn problems(files: &[(String, String)]) -> Vec<String> {
    let mut found = Vec::new();
    for (path, text) in files {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let raw: Vec<&str> = text.lines().collect();
        let misread = misread(path, &raw);
        if !misread.is_empty() {
            found.extend(misread);
            continue;
        }
        let lines = fuzzing::significant(&raw);
        for at in outside_block_scalars(&lines) {
            let line = lines[at];
            let item = fuzzing::item(line.text);
            let uses = read(item)
                .filter(|(key, _)| key.eq_ignore_ascii_case("uses"))
                .map(|(_, value)| names(value))
                // A `uses:` after a tag, which may change what the key reads
                // as: it passes only where it runs another action.
                .or_else(|| {
                    fuzzing::entry(without_properties(item))
                        .filter(|(key, _)| key.eq_ignore_ascii_case("uses"))
                        .map(|(_, value)| names(value).filter(|runs| !runs))
                });
            match uses {
                Some(Some(true)) => found.extend(step(path, &lines, at)),
                Some(Some(false)) => {}
                Some(None) => found.push(format!(
                    "{path}:{number}: the check cannot tell whether this `uses:` runs `{ACTION}`. \
                     Write `uses:` and what it runs on one line, plain or in quotes, without an \
                     alias, a tag or an escape (ADR 0156).",
                    number = line.number,
                )),
                None if line.text.to_ascii_lowercase().contains(ACTION) => found.push(format!(
                    "{path}:{number}: the line names `{ACTION}`, but not in a `uses:` that the \
                     check reads. Name the action only in the `uses:` of a step, on its line: \
                     `uses: {ACTION}@<commit>` (ADR 0156).",
                    number = line.number,
                )),
                None => {}
            }
        }
    }
    found
}

/// A refusal for each line of `raw` that holds a character which YAML
/// readers may read otherwise than the check does: white space other than a
/// space or a tab, which Rust's `trim` takes for a blank but YAML does not,
/// as it reads one as part of a name or a value, or as a line break, or
/// refuses it; a control character other than a tab, such as a NUL, which
/// YamlDotNet 16.3.0 skips where a token may start and takes for the end of
/// a comment, and others refuse; and a byte order mark, which some YAML
/// readers skip at the start of any line
/// ([`crate::workflows::misread_character`]).
fn misread(path: &str, raw: &[&str]) -> Vec<String> {
    raw.iter()
        .enumerate()
        .filter_map(|(at, line)| {
            let character = crate::workflows::misread_character(line)?;
            Some(format!(
                "{path}:{number}: the line holds U+{code:04X}, which YAML readers may read \
                 otherwise than this check: white space other than a space or a tab, a control \
                 character other than a tab, or a byte order mark after the start of the file. \
                 Take it out, or write a space, a tab or a line feed in its place (ADR 0156, ADR \
                 0158).",
                number = at + 1,
                code = u32::from(character),
            ))
        })
        .collect()
}

/// Whether `value`, what follows a `uses:`, names [`ACTION`] at some
/// version: `None` where the check cannot tell, since `value` is not a
/// scalar that it reads, plain or in quotes, on the line.
fn names(value: &str) -> Option<bool> {
    let value = fuzzing::unquoted(without_anchors(value));
    let read = !value.is_empty()
        && !value.starts_with(['*', '!', '|', '>', '"', '\'', '&', '{', '['])
        && !value.contains('\\');
    if !read {
        return None;
    }
    let value = value.trim().to_ascii_lowercase();
    match value.strip_prefix(ACTION).map(|rest| rest.chars().next()) {
        // GitHub reads the owner and the repository in any case.
        Some(Some('@')) => Some(true),
        // Another repository, whose name only starts with the action's.
        Some(Some(next)) if next.is_ascii_alphanumeric() || matches!(next, '-' | '_' | '.') => {
            Some(false)
        }
        // No version, or a path in the action's repository.
        Some(_) => None,
        None => Some(false),
    }
}

/// What is wrong with the step whose `uses:`, on line `at`, names the
/// action.
fn step(path: &str, lines: &[Line], at: usize) -> Vec<String> {
    let uses = lines[at];
    let action = read(fuzzing::item(uses.text)).map_or("", |(_, value)| value);
    let action = fuzzing::unquoted(without_anchors(action));
    let Some(dash) = fuzzing::step_start(lines, at) else {
        return vec![format!(
            "{path}:{number}: the check cannot find the step that this `uses:` is part of. Write \
             the step as a block mapping, one key a line, under `- ` (ADR 0156).",
            number = uses.number,
        )];
    };
    // The step's keys, which are where those of the line `- …` are.
    let column = fuzzing::key_column(lines[dash]);
    let mut keys = vec![dash];
    keys.extend(fuzzing::keys_at(lines, dash + 1, column));
    let mut withs = Vec::new();
    for &key in &keys {
        // The line `- …` holds the step's first key; any other that starts
        // an item holds none.
        let text = if key == dash {
            fuzzing::item(lines[key].text)
        } else {
            lines[key].text
        };
        match read(text) {
            Some((name, value)) if name.eq_ignore_ascii_case("with") => withs.push((key, value)),
            Some(_) => {}
            None => {
                return vec![format!(
                    "{path}:{number}: the check does not read this line of a step that runs \
                     `{ACTION}`. Write each key of the step on a line of its own, as `name: \
                     value`, the name plain or in quotes (ADR 0156).",
                    number = lines[key].number,
                )];
            }
        }
    }
    let (with, given) = match withs[..] {
        [] => return vec![no_fallback(path, uses.number, action)],
        [with] => with,
        [_, (second, _), ..] => {
            return vec![format!(
                "{path}:{number}: the step has a second `with:`. Give it one, as a block \
                 mapping, one input a line, `fallback: none` among them (ADR 0156).",
                number = lines[second].number,
            )];
        }
    };
    if !without_anchors(given).is_empty() {
        return vec![format!(
            "{path}:{number}: the step's `with:` is `{given}`, which the check does not read. \
             Write it as a block mapping, one input a line, `fallback: none` among them (ADR \
             0156).",
            number = lines[with].number,
        )];
    }
    // The lines of the `with:`: those below it, up to the step's next key.
    let end = (with + 1..lines.len())
        .find(|&next| lines[next].indent <= column)
        .unwrap_or(lines.len());
    let Some(first) = lines.get(with + 1..end).and_then(<[Line]>::first) else {
        return vec![no_fallback(path, uses.number, action)];
    };
    let mut found = Vec::new();
    // Each input: the number of its line, its name and its value, as written.
    let mut inputs = Vec::new();
    // The name of the input on the lines above, and whether its value going
    // on to the next line was refused yet.
    let mut above: Option<(&str, bool)> = None;
    for line in &lines[with + 1..end] {
        if line.indent > first.indent {
            if let Some((name, refused)) = above.as_mut()
                && !*refused
                && matters(name)
            {
                found.push(format!(
                    "{path}:{number}: the value of `{name}` goes on to this line, which the check \
                     does not read. Write `{name}` and its value on one line (ADR 0156).",
                    number = line.number,
                ));
                *refused = true;
            }
            continue;
        }
        match read(line.text).filter(|_| line.indent == first.indent) {
            Some((name, value)) => {
                inputs.push((line.number, name, value));
                above = Some((name, false));
            }
            None => {
                found.push(format!(
                    "{path}:{number}: the check does not read this line of the step's `with:`. \
                     Write each input on a line of its own, as `name: value`, the name plain or \
                     in quotes (ADR 0156).",
                    number = line.number,
                ));
                above = None;
            }
        }
    }
    let mut fallbacks = 0;
    for (number, name, value) in inputs {
        let lower = name.to_ascii_lowercase();
        if !matters(&lower) {
            continue;
        }
        if lower == "fallback" {
            fallbacks += 1;
        }
        let read = fuzzing::unquoted(without_anchors(value));
        if name != lower {
            found.push(format!(
                "{path}:{number}: the step's `with:` names the input `{name}`, which the action \
                 calls `{lower}`. Write it `{lower}`, so that what the step gives the action does \
                 not hang on how GitHub matches the names of inputs (ADR 0156)."
            ));
        } else if lower == "fallback" && read != "none" {
            found.push(format!(
                "{path}:{number}: the step's `with:` sets `fallback: {value}`. Where the action's \
                 manifest, at the commit that the step names, holds no hash for the tool's \
                 version, the action then installs the tool another way, which no hash of the \
                 manifest checks, and the job still passes. Set `fallback: none`, so that the job \
                 fails instead (ADR 0156)."
            ));
        } else if lower == "checksum" && read != "true" {
            found.push(format!(
                "{path}:{number}: the step's `with:` sets `checksum: {value}`. Anything but \
                 `true`, the action's default, can turn off its check of the tool's release \
                 against the hash that its manifest holds. Leave `checksum` out, or set it to \
                 `true` (ADR 0156)."
            ));
        }
    }
    if fallbacks == 0 {
        found.push(no_fallback(path, uses.number, action));
    }
    found
}

/// Whether the input `name` is one whose value the check reads: `fallback`
/// or `checksum`, in any case.
fn matters(name: &str) -> bool {
    name.eq_ignore_ascii_case("fallback") || name.eq_ignore_ascii_case("checksum")
}

/// What to say of the step whose `uses:`, on line `number`, names `action`,
/// and which gives it no `fallback`.
fn no_fallback(path: &str, number: usize, action: &str) -> String {
    format!(
        "{path}:{number}: the step runs `{action}` without `fallback: none`. Where the action's \
         manifest, at that commit, holds no hash for the tool's version, the action then has \
         cargo-binstall fetch or build the tool, which no hash of the manifest checks, and the \
         job still passes. Give the step, at the indentation of its `uses:`:\n\nwith:\n  tool: \
         <tool>@<version>\n  fallback: none\n\nso that the job fails instead (ADR 0156)."
    )
}

/// The key of `text`, a line of a block mapping, and what follows its
/// colon: the key after its anchors, if it is a name, plain or in quotes.
fn read(text: &str) -> Option<(&str, &str)> {
    fuzzing::entry(without_anchors(text))
}

/// `text` without the anchors, `&name`, that start it, and the blanks after
/// each. YAML reads the node that follows an anchor as it reads one without.
fn without_anchors(text: &str) -> &str {
    without_words(text, &['&'])
}

/// `text` without the anchors and tags, `&name` and `!name`, that start it,
/// and the blanks after each. Only to find where a block scalar starts: a
/// tag may change what a key or a value reads as, but a node that starts
/// with `|` or `>` after it is a block scalar all the same.
fn without_properties(text: &str) -> &str {
    without_words(text, &['&', '!'])
}

/// `text` without the words, up to a blank, that start it and start with
/// one of `marks`, and the blanks after each: spaces and tabs.
fn without_words<'a>(text: &'a str, marks: &[char]) -> &'a str {
    const BLANKS: [char; 2] = [' ', '\t'];
    let mut text = text;
    while text.starts_with(marks) {
        text = text
            .find(BLANKS)
            .map_or("", |end| text[end..].trim_start_matches(BLANKS));
    }
    text
}

/// The index of each line of `lines` but those of a block scalar, such as a
/// `run: |` script, which are text, whatever they hold.
fn outside_block_scalars(lines: &[Line]) -> Vec<usize> {
    let mut outside = Vec::new();
    // The column that the lines of the block scalar above are indented
    // further than.
    let mut scalar = None;
    for (at, line) in lines.iter().enumerate() {
        if let Some(column) = scalar {
            if line.indent > column {
                continue;
            }
            scalar = None;
        }
        outside.push(at);
        // A block scalar is a key's value, or an item, that starts with `|`
        // or `>`, after its anchors and tags, whatever the key's own.
        let item = without_properties(fuzzing::item(line.text));
        let (value, column) = match fuzzing::entry(item) {
            Some((_, value)) => (value, fuzzing::key_column(*line)),
            None => (item, line.indent),
        };
        if without_properties(value).starts_with(['|', '>']) {
            scalar = Some(column);
        }
    }
    outside
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The commit that the steps name.
    const COMMIT: &str = "501bf3595e5fdb7b77ce4ef5d2296dfecfe6602c";

    /// A workflow whose one job's `steps` start on line 7.
    fn workflow(steps: &str) -> String {
        format!(
            "name: Commit\non: push\njobs:\n  unused:\n    runs-on: ubuntu-latest\n    steps:\n\
             {steps}"
        )
    }

    /// A step that runs the action, whose `uses:` is on its first line,
    /// with `inputs`, each a line of its `with:`.
    fn install(inputs: &[&str]) -> String {
        let mut step = vec![
            format!("      - uses: taiki-e/install-action@{COMMIT} # v2.91.3"),
            "        with:".to_owned(),
        ];
        step.extend(inputs.iter().map(|input| format!("          {input}")));
        step.push(String::new());
        step.join("\n")
    }

    fn check_one(text: &str) -> Vec<String> {
        problems(&[(".github/workflows/commit.yml".to_owned(), text.to_owned())])
    }

    #[test]
    fn a_step_that_falls_back_to_nothing_passes() {
        let plain = workflow(&install(&["tool: cargo-machete@0.10.1", "fallback: none"]));
        assert_eq!(check_one(&plain), Vec::<String>::new(), "{plain}");

        let quoted = workflow(&install(&[
            "fallback: \"none\" # nothing else",
            "tool: 'cargo-deny@0.22.3'",
            "checksum: 'true'",
        ]));
        assert_eq!(check_one(&quoted), Vec::<String>::new(), "{quoted}");

        let named = workflow(&format!(
            "      - name: Install cargo-mutants\n        uses: \"taiki-e/install-action@{COMMIT}\"\n        \
             with:\n          tool: cargo-mutants@27.1.0\n          fallback: none\n"
        ));
        assert_eq!(check_one(&named), Vec::<String>::new(), "{named}");
    }

    #[test]
    fn other_steps_need_no_fallback() {
        let text = workflow(&format!(
            "      - uses: actions/checkout@{COMMIT}\n        with:\n          \
             persist-credentials: false\n      - uses: taiki-e/cache-cargo-install-action@{COMMIT}\n        \
             with:\n          tool: cargo-machete\n      - uses: taiki-e/install-action-fork@{COMMIT}\n      \
             - run: |\n          uses: taiki-e/install-action@{COMMIT}\n"
        ));
        assert_eq!(check_one(&text), Vec::<String>::new(), "{text}");
    }

    #[test]
    fn a_step_without_fallback_none_is_refused_with_the_input_to_add() {
        let wanted = format!(
            ".github/workflows/commit.yml:7: the step runs `taiki-e/install-action@{COMMIT}` \
             without `fallback: none`. Where the action's manifest, at that commit, holds no hash \
             for the tool's version, the action then has cargo-binstall fetch or build the tool, \
             which no hash of the manifest checks, and the job still passes. Give the step, at \
             the indentation of its `uses:`:\n\nwith:\n  tool: <tool>@<version>\n  fallback: \
             none\n\nso that the job fails instead (ADR 0156)."
        );
        let without = check_one(&workflow(&install(&["tool: cargo-machete@0.10.1"])));
        assert_eq!(without, vec![wanted.clone()]);

        let no_inputs = workflow(&format!("      - uses: taiki-e/install-action@{COMMIT}\n"));
        assert_eq!(check_one(&no_inputs), vec![wanted.clone()], "{no_inputs}");

        let empty = workflow(&install(&[]));
        assert_eq!(check_one(&empty), vec![wanted], "{empty}");
    }

    #[test]
    fn a_step_that_falls_back_to_another_way_is_refused() {
        for (value, shown) in [
            ("cargo-binstall", "cargo-binstall"),
            ("None", "None"),
            ("'none '", "'none '"),
            ("${{ inputs.fallback }}", "${{ inputs.fallback }}"),
        ] {
            let found = check_one(&workflow(&install(&[
                "tool: cargo-machete@0.10.1",
                &format!("fallback: {value}"),
            ])));
            assert_eq!(found.len(), 1, "{value}: {found:?}");
            assert!(
                found[0].starts_with(&format!(
                    ".github/workflows/commit.yml:10: the step's `with:` sets `fallback: {shown}`. \
                     Where the action's manifest"
                )) && found[0]
                    .ends_with("Set `fallback: none`, so that the job fails instead (ADR 0156)."),
                "{value}: {found:?}"
            );
        }

        // A second `fallback` is refused, whichever YAML reader keeps it.
        let twice = check_one(&workflow(&install(&[
            "fallback: none",
            "fallback: cargo-binstall",
        ])));
        assert_eq!(twice.len(), 1, "{twice:?}");
        assert!(
            twice[0].starts_with(
                ".github/workflows/commit.yml:10: the step's `with:` sets `fallback: \
                 cargo-binstall`."
            ),
            "{twice:?}"
        );
    }

    #[test]
    fn a_step_that_may_turn_the_checksum_off_is_refused() {
        for value in ["false", "\"false\"", "${{ inputs.checksum }}", "yes"] {
            let found = check_one(&workflow(&install(&[
                "tool: cargo-machete@0.10.1",
                &format!("checksum: {value}"),
                "fallback: none",
            ])));
            assert_eq!(
                found,
                vec![format!(
                    ".github/workflows/commit.yml:10: the step's `with:` sets `checksum: {value}`. \
                     Anything but `true`, the action's default, can turn off its check of the \
                     tool's release against the hash that its manifest holds. Leave `checksum` \
                     out, or set it to `true` (ADR 0156)."
                )],
                "{value}"
            );
        }
    }

    #[test]
    fn a_with_that_the_check_cannot_read_is_refused() {
        for given in [
            "{tool: cargo-machete@0.10.1, fallback: none}",
            "*inputs",
            "&inputs {tool: cargo-machete@0.10.1, fallback: none}",
            "|",
        ] {
            let text = workflow(&format!(
                "      - uses: taiki-e/install-action@{COMMIT}\n        with: {given}\n"
            ));
            assert_eq!(
                check_one(&text),
                vec![format!(
                    ".github/workflows/commit.yml:8: the step's `with:` is `{given}`, which the \
                     check does not read. Write it as a block mapping, one input a line, \
                     `fallback: none` among them (ADR 0156)."
                )],
                "{text}"
            );
        }
    }

    #[test]
    fn keys_after_an_anchor_are_read() {
        let no_fallback = check_one(&workflow(&format!(
            "      - &step uses: taiki-e/install-action@{COMMIT}\n        with:\n          \
             tool: cargo-machete@0.10.1\n"
        )));
        assert_eq!(no_fallback.len(), 1, "{no_fallback:?}");
        assert!(
            no_fallback[0].starts_with(&format!(
                ".github/workflows/commit.yml:7: the step runs `taiki-e/install-action@{COMMIT}` \
                 without `fallback: none`."
            )),
            "{no_fallback:?}"
        );

        let checksum = check_one(&workflow(&install(&[
            "tool: cargo-machete@0.10.1",
            "fallback: none",
            "&off checksum: false",
        ])));
        assert_eq!(checksum.len(), 1, "{checksum:?}");
        assert!(
            checksum[0].starts_with(
                ".github/workflows/commit.yml:11: the step's `with:` sets `checksum: false`."
            ),
            "{checksum:?}"
        );

        for passes in [
            workflow(&install(&[
                "tool: cargo-machete@0.10.1",
                "&none fallback: &n none",
            ])),
            workflow(&format!(
                "      - uses: &action taiki-e/install-action@{COMMIT}\n        with: &inputs\n          \
                 tool: cargo-machete@0.10.1\n          fallback: none\n"
            )),
        ] {
            assert_eq!(check_one(&passes), Vec::<String>::new(), "{passes}");
        }
    }

    #[test]
    fn keys_in_another_case_are_read() {
        let uses = check_one(&workflow(&format!(
            "      - Uses: taiki-e/install-action@{COMMIT}\n        With:\n          \
             tool: cargo-machete@0.10.1\n"
        )));
        assert_eq!(uses.len(), 1, "{uses:?}");
        assert!(
            uses[0].starts_with(".github/workflows/commit.yml:7: the step runs "),
            "{uses:?}"
        );

        let with = workflow(&format!(
            "      - USES: taiki-e/install-action@{COMMIT}\n        WITH:\n          \
             tool: cargo-machete@0.10.1\n          fallback: none\n"
        ));
        assert_eq!(check_one(&with), Vec::<String>::new(), "{with}");

        for (input, name) in [
            ("CHECKSUM: false", "CHECKSUM"),
            ("Checksum: true", "Checksum"),
            ("Fallback: none", "Fallback"),
        ] {
            let found = check_one(&workflow(&install(&[
                "tool: cargo-machete@0.10.1",
                input,
                if name.eq_ignore_ascii_case("fallback") {
                    "tool-cache: true"
                } else {
                    "fallback: none"
                },
            ])));
            let lower = name.to_ascii_lowercase();
            assert_eq!(
                found,
                vec![format!(
                    ".github/workflows/commit.yml:10: the step's `with:` names the input \
                     `{name}`, which the action calls `{lower}`. Write it `{lower}`, so that what \
                     the step gives the action does not hang on how GitHub matches the names of \
                     inputs (ADR 0156)."
                )],
                "{input}"
            );
        }
    }

    #[test]
    fn a_value_that_goes_on_to_the_next_line_is_refused() {
        for (inputs, wanted) in [
            (
                vec![
                    "tool: cargo-machete@0.10.1",
                    "fallback: none",
                    "  cargo-binstall",
                ],
                vec![
                    ".github/workflows/commit.yml:11: the value of `fallback` goes on to this \
                     line, which the check does not read. Write `fallback` and its value on one \
                     line (ADR 0156).",
                ],
            ),
            (
                vec!["fallback: none", "checksum: >-", "  true", "  false"],
                vec![
                    ".github/workflows/commit.yml:11: the value of `checksum` goes on to this \
                     line, which the check does not read. Write `checksum` and its value on one \
                     line (ADR 0156).",
                    ".github/workflows/commit.yml:10: the step's `with:` sets `checksum: >-`. \
                     Anything but `true`, the action's default, can turn off its check of the \
                     tool's release against the hash that its manifest holds. Leave `checksum` \
                     out, or set it to `true` (ADR 0156).",
                ],
            ),
        ] {
            let found = check_one(&workflow(&install(&inputs)));
            assert_eq!(found, wanted, "{inputs:?}");
        }

        // The value of another input may go on: the check does not read it.
        let tool = workflow(&install(&[
            "tool: |",
            "  cargo-machete@0.10.1",
            "fallback: none",
        ]));
        assert_eq!(check_one(&tool), Vec::<String>::new(), "{tool}");
    }

    #[test]
    fn a_step_that_the_check_does_not_read_is_refused() {
        let unread_key = |number: usize| {
            format!(
                ".github/workflows/commit.yml:{number}: the check does not read this line of a \
                 step that runs `taiki-e/install-action`. Write each key of the step on a line of \
                 its own, as `name: value`, the name plain or in quotes (ADR 0156)."
            )
        };
        for (step, wanted) in [
            (
                format!(
                    "      - uses: taiki-e/install-action@{COMMIT}\n        ? with\n        : {{fallback: none}}\n"
                ),
                unread_key(8),
            ),
            (
                format!(
                    "      - uses: taiki-e/install-action@{COMMIT}\n        \"wi\\x74h\":\n          \
                     fallback: none\n"
                ),
                unread_key(8),
            ),
            (
                format!(
                    "      - <<: *base\n        uses: taiki-e/install-action@{COMMIT}\n        \
                     with:\n          fallback: none\n"
                ),
                unread_key(7),
            ),
            (
                format!(
                    "      - uses: taiki-e/install-action@{COMMIT}\n        env:\n        - with:\n            \
                     fallback: none\n"
                ),
                unread_key(9),
            ),
            (
                format!(
                    "      - uses: taiki-e/install-action@{COMMIT}\n        with:\n          \
                     fallback: none\n        With:\n          fallback: cargo-binstall\n"
                ),
                ".github/workflows/commit.yml:10: the step has a second `with:`. Give it one, as \
                 a block mapping, one input a line, `fallback: none` among them (ADR 0156)."
                    .to_owned(),
            ),
        ] {
            let text = workflow(&step);
            assert_eq!(check_one(&text), vec![wanted], "{text}");
        }

        let unread_input = |number: usize| {
            format!(
                ".github/workflows/commit.yml:{number}: the check does not read this line of the \
                 step's `with:`. Write each input on a line of its own, as `name: value`, the \
                 name plain or in quotes (ADR 0156)."
            )
        };
        let merged = check_one(&workflow(&install(&["<<: *inputs", "fallback: none"])));
        assert_eq!(merged, vec![unread_input(9)]);
        let listed = check_one(&workflow(&install(&["- fallback: none"])));
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(listed[0], unread_input(9));
        let less = check_one(&workflow(&install(&[
            "  tool: cargo-machete@0.10.1",
            "fallback: none",
        ])));
        assert_eq!(less.len(), 2, "{less:?}");
        assert_eq!(less[0], unread_input(10));
    }

    #[test]
    fn lines_that_name_the_action_elsewhere_are_refused() {
        let elsewhere = |number: usize| {
            format!(
                ".github/workflows/commit.yml:{number}: the line names \
                 `taiki-e/install-action`, but not in a `uses:` that the check reads. Name the \
                 action only in the `uses:` of a step, on its line: `uses: \
                 taiki-e/install-action@<commit>` (ADR 0156)."
            )
        };
        let unknown = |number: usize| {
            format!(
                ".github/workflows/commit.yml:{number}: the check cannot tell whether this \
                 `uses:` runs `taiki-e/install-action`. Write `uses:` and what it runs on one \
                 line, plain or in quotes, without an alias, a tag or an escape (ADR 0156)."
            )
        };
        for (steps, wanted) in [
            (
                format!("      - uses:\n          taiki-e/install-action@{COMMIT}\n"),
                vec![unknown(7), elsewhere(8)],
            ),
            (
                format!(
                    "      - {{uses: taiki-e/install-action@{COMMIT}, with: {{tool: cargo-machete}}}}\n"
                ),
                vec![elsewhere(7)],
            ),
            (
                format!(
                    "      - name: Install with taiki-e/install-action@v2\n        uses: \
                     actions/checkout@{COMMIT}\n"
                ),
                vec![elsewhere(7)],
            ),
            ("      - uses: *install\n".to_owned(), vec![unknown(7)]),
            (
                format!("      - uses: !!str taiki-e/install-action@{COMMIT}\n"),
                vec![unknown(7)],
            ),
            (
                format!("      - uses: \"taiki-e/install-action\\x40{COMMIT}\"\n"),
                vec![unknown(7)],
            ),
            (
                format!("      - uses: \"\\x74aiki-e/install-action@{COMMIT}\"\n"),
                vec![unknown(7)],
            ),
            (
                format!("      - uses: >-\n          taiki-e/install-action@{COMMIT}\n"),
                vec![unknown(7)],
            ),
            (
                format!(
                    "      - name: Install with Taiki-E/Install-Action@v2\n        uses: \
                     actions/checkout@{COMMIT}\n"
                ),
                vec![elsewhere(7)],
            ),
            // A `uses:` after a tag, which may change what the key reads as,
            // passes only where it runs another action.
            (
                format!("      - !!str uses: taiki-e/install-action@{COMMIT}\n"),
                vec![unknown(7)],
            ),
            (
                format!("      - !!str uses: >-\n          taiki-e/install-action@{COMMIT}\n"),
                vec![unknown(7)],
            ),
            (
                format!("      - !!str uses: actions/checkout@{COMMIT}\n"),
                vec![],
            ),
            (
                format!("      - uses: taiki-e/install-action/tools@{COMMIT}\n"),
                vec![unknown(7)],
            ),
            (
                "      - uses: taiki-e/install-action\n".to_owned(),
                vec![unknown(7)],
            ),
            (
                format!("      - uses: |-\n          taiki-e/install-action@{COMMIT}\n"),
                vec![unknown(7)],
            ),
        ] {
            let text = workflow(&steps);
            assert_eq!(check_one(&text), wanted, "{text}");
        }
    }

    #[test]
    fn block_scalars_are_text_after_anchors_and_tags_and_as_items() {
        let text = format!(
            "name: Commit\non:\n  push:\n    branches:\n      - >-\n        \
             taiki-e/install-action@{COMMIT}\njobs:\n  unused:\n    runs-on: ubuntu-latest\n    \
             steps:\n      - run: &script |\n          uses: taiki-e/install-action@{COMMIT}\n      \
             - run: echo\n        env:\n          NOTE: >\n            taiki-e/install-action@{COMMIT}\n      \
             - run: !!str |\n          uses: taiki-e/install-action@{COMMIT}\n      \
             - !!str run: &tagged !<tag:yaml.org,2002:str> >-\n          \
             taiki-e/install-action@{COMMIT}\n      - !!str |\n        taiki-e/install-action@{COMMIT}\n"
        );
        assert_eq!(check_one(&text), Vec::<String>::new(), "{text}");
    }

    #[test]
    fn what_follows_a_block_scalar_at_its_column_is_read() {
        let after_a_key = workflow(&format!(
            "      - name: Install\n        if: |\n          always()\n        \
             uses: taiki-e/install-action@{COMMIT}\n        with:\n          \
             tool: cargo-machete@0.10.1\n"
        ));
        let found = check_one(&after_a_key);
        assert_eq!(found.len(), 1, "{after_a_key}\n{found:?}");
        assert!(
            found[0].starts_with(".github/workflows/commit.yml:10: the step runs "),
            "{found:?}"
        );

        let after_an_item = workflow(&format!(
            "      - |\n        echo\n      - uses: taiki-e/install-action@{COMMIT}\n        \
             with:\n          tool: cargo-machete@0.10.1\n"
        ));
        let found = check_one(&after_an_item);
        assert_eq!(found.len(), 1, "{after_an_item}\n{found:?}");
        assert!(
            found[0].starts_with(".github/workflows/commit.yml:9: the step runs "),
            "{found:?}"
        );
    }

    #[test]
    fn a_line_that_yaml_readers_may_read_otherwise_is_refused() {
        let misread = |number: usize, code: &str| {
            vec![format!(
                ".github/workflows/commit.yml:{number}: the line holds U+{code}, which YAML \
                 readers may read otherwise than this check: white space other than a space or a \
                 tab, a control character other than a tab, or a byte order mark after the start \
                 of the file. Take it out, or write a space, a tab or a line feed in its place \
                 (ADR 0156, ADR 0158)."
            )]
        };
        // To YAML, a no-break space is part of a name or a value: the action
        // gets no `fallback`, or another value.
        for input in [
            "&f \u{a0}fallback: none",
            "fallback\u{a0}: none",
            "fallback: none\u{a0}",
        ] {
            let text = workflow(&install(&["tool: cargo-machete@0.10.1", input]));
            assert_eq!(check_one(&text), misread(10, "00A0"), "{input:?}");
        }
        for (steps, wanted) in [
            // No comment to YAML, which reads a step that runs the action.
            (
                format!(
                    "      - {{name: Install\u{a0}# tools, uses: taiki-e/install-action@{COMMIT}}}\n"
                ),
                misread(7, "00A0"),
            ),
            // Some YAML readers skip a byte order mark at the start of a
            // line, and read a `uses:` of the step above.
            (
                format!(
                    "      - name: Install\n\u{feff}       uses: \"taiki-e/install\\x2daction@{COMMIT}\"\n        \
                     with:\n          tool: cargo-machete@0.10.1\n"
                ),
                misread(8, "FEFF"),
            ),
            (
                format!("      - \u{3000}uses: taiki-e/install-action@{COMMIT}\n"),
                misread(7, "3000"),
            ),
            // YamlDotNet 16.3.0 skips a NUL before a key's name. Here it reads
            // a step that runs the action without `fallback`, whose keys line
            // up after the NUL, where the check reads no `uses:`, and an
            // escape keeps the action's name out of the line's text.
            (
                format!(
                    "      - \0uses: \"taiki-e/install\\x2daction@{COMMIT}\"\n         with:\n           \
                     tool: cargo-machete@0.10.1\n"
                ),
                misread(7, "0000"),
            ),
            // And a NUL after a key's name, after a `-` or a `:`, or in a
            // comment, which it takes for the comment's end.
            (
                format!(
                    "      - uses\0: \"taiki-e/install\\x2daction@{COMMIT}\"\n        with:\n          \
                     tool: cargo-machete@0.10.1\n"
                ),
                misread(7, "0000"),
            ),
            (
                format!(
                    "      -\0uses: \"taiki-e/install\\x2daction@{COMMIT}\"\n        with:\n          \
                     tool: cargo-machete@0.10.1\n"
                ),
                misread(7, "0000"),
            ),
            (
                format!(
                    "      - uses:\0\"taiki-e/install\\x2daction@{COMMIT}\"\n        with:\n          \
                     tool: cargo-machete@0.10.1\n"
                ),
                misread(7, "0000"),
            ),
            (
                format!(
                    "    #\0- uses: \"taiki-e/install\\x2daction@{COMMIT}\"\n        with:\n          \
                     tool: cargo-machete@0.10.1\n"
                ),
                misread(7, "0000"),
            ),
            // Some YAML readers break a line at U+2028, and read an input
            // in what the check takes for a comment.
            (
                install(&[
                    "tool: cargo-machete@0.10.1",
                    "fallback: none # a\u{2028}          checksum: false",
                ]),
                misread(10, "2028"),
            ),
        ] {
            let text = workflow(&steps);
            assert_eq!(check_one(&text), wanted, "{text:?}");
        }

        // A NUL after `jobs`, which YamlDotNet 16.3.0 skips, hid every job
        // from the pin check. This check reads no `jobs:`, but refuses the
        // line on its own, so as not to stand on the other being run (ADR
        // 0158).
        let jobs = workflow(&install(&["tool: cargo-machete@0.10.1", "fallback: none"]))
            .replacen("jobs:", "jobs\0:", 1);
        assert_eq!(check_one(&jobs), misread(3, "0000"), "{jobs:?}");

        // A byte order mark at the start of the file is no line's, and a tab
        // is a blank, or text in a script.
        let marked = format!(
            "\u{feff}{}",
            workflow(&format!(
                "      - run: |\n          printf 'a\tb'\n{}",
                install(&[
                    "tool: cargo-machete@0.10.1",
                    "fallback: none\t# nothing else"
                ])
            ))
        );
        assert_eq!(check_one(&marked), Vec::<String>::new(), "{marked:?}");
    }

    #[test]
    fn the_action_is_known_in_any_case() {
        let text = workflow(&install(&["tool: cargo-machete@0.10.1"]))
            .replace("taiki-e/install-action@", "Taiki-E/Install-Action@");
        let found = check_one(&text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].starts_with(&format!(
                ".github/workflows/commit.yml:7: the step runs `Taiki-E/Install-Action@{COMMIT}` \
                 without `fallback: none`."
            )),
            "{found:?}"
        );
    }

    #[test]
    fn each_workflow_and_each_step_is_checked() {
        let good = install(&["tool: cargo-deny@0.22.3", "fallback: none"]);
        let bad = install(&["tool: cargo-machete@0.10.1"]);
        let found = problems(&[
            (
                ".github/workflows/commit.yml".to_owned(),
                workflow(&format!("{good}{bad}")),
            ),
            (".github/workflows/rescan.yml".to_owned(), workflow(&bad)),
        ]);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].starts_with(".github/workflows/commit.yml:11: "),
            "{found:?}"
        );
        assert!(
            found[1].starts_with(".github/workflows/rescan.yml:7: "),
            "{found:?}"
        );
    }

    #[test]
    fn each_workflow_under_the_root_is_read() {
        let root = tempfile::tempdir().expect("a temporary folder");
        let workflows = root.path().join(".github/workflows");
        std::fs::create_dir_all(workflows.join("folder.yml")).expect("the folders");
        let bad = workflow(&install(&["tool: cargo-machete@0.10.1"]));
        for name in ["rescan.YAML", "notes.md", "commit.yml"] {
            std::fs::write(workflows.join(name), &bad).expect("a workflow");
        }

        let found = check(root.path());
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found[0].starts_with(".github/workflows/commit.yml:7: the step runs "),
            "{found:?}"
        );
        assert!(
            found[1].starts_with(".github/workflows/rescan.YAML:7: the step runs "),
            "{found:?}"
        );

        let none = check(&root.path().join("elsewhere"));
        assert_eq!(none, Vec::<String>::new());
    }
}
