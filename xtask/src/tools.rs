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
//! The check reads the workflows line by line, as [`crate::fuzzing`] does,
//! in the block style that [`crate::workflows`] requires where a job or a
//! step may be: one key a line. It looks at each step whose `uses:` names
//! the action, [`ACTION`], in any case, and reads its `with:` as a block
//! mapping, one input a line. It refuses a `with:` written otherwise, as in
//! flow style or as an alias, since it cannot read what that holds. What an
//! `env:` gives the action is left to review.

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
        let lines = fuzzing::significant(&raw);
        for (at, key, value) in fuzzing::keys(&lines) {
            let action = fuzzing::unquoted(value);
            if key == "uses" && runs_the_action(action) {
                found.extend(step(path, &lines, at, action));
            }
        }
    }
    found
}

/// Whether `action`, as a step's `uses:` names it, is [`ACTION`] at some
/// version. GitHub reads the owner and the repository in any case.
fn runs_the_action(action: &str) -> bool {
    action
        .to_ascii_lowercase()
        .strip_prefix(ACTION)
        .is_some_and(|version| version.starts_with('@'))
}

/// What is wrong with the step whose `uses:`, on line `at`, names `action`.
fn step(path: &str, lines: &[Line], at: usize, action: &str) -> Vec<String> {
    let uses = lines[at];
    let Some(dash) = fuzzing::step_start(lines, at) else {
        return vec![format!(
            "{path}:{number}: the check cannot find the step that this `uses:` is part of. Write \
             the step as a block mapping, one key a line, under `- `.",
            number = uses.number,
        )];
    };
    let column = fuzzing::key_column(lines[dash]);
    let mut keys = vec![dash];
    keys.extend(fuzzing::keys_at(lines, dash + 1, column));
    let Some(with) = fuzzing::key(lines, &keys, "with") else {
        return vec![no_fallback(path, uses.number, action)];
    };
    let (_, given) = fuzzing::entry(fuzzing::item(lines[with].text)).unwrap_or_default();
    if !given.is_empty() {
        return vec![format!(
            "{path}:{number}: the step's `with:` is `{given}`, which the check does not read. \
             Write it as a block mapping, one input a line, `fallback: none` among them (ADR \
             0156).",
            number = lines[with].number,
        )];
    }
    // Each input: the number of its line, its name and its value, as written.
    let inputs: Vec<(usize, &str, &str)> = fuzzing::below(lines, with)
        .into_iter()
        .filter_map(|at| {
            fuzzing::entry(lines[at].text).map(|(name, value)| (lines[at].number, name, value))
        })
        .collect();
    let mut found = Vec::new();
    if !inputs.iter().any(|&(_, name, _)| name == "fallback") {
        found.push(no_fallback(path, uses.number, action));
    }
    for &(number, name, value) in &inputs {
        if name == "fallback" && fuzzing::unquoted(value) != "none" {
            found.push(format!(
                "{path}:{number}: the step's `with:` sets `fallback: {value}`. Where the action's \
                 manifest, at the commit that the step names, holds no hash for the tool's \
                 version, the action then installs the tool another way, which no hash of the \
                 manifest checks, and the job still passes. Set `fallback: none`, so that the job \
                 fails instead (ADR 0156)."
            ));
        }
        if name == "checksum" && fuzzing::unquoted(value) != "true" {
            found.push(format!(
                "{path}:{number}: the step's `with:` sets `checksum: {value}`. Anything but \
                 `true`, the action's default, can turn off its check of the tool's release \
                 against the hash that its manifest holds. Leave `checksum` out, or set it to \
                 `true` (ADR 0156)."
            ));
        }
    }
    found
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
        let found = check_one(&workflow(&install(&[
            "tool: cargo-machete@0.10.1",
            "checksum: false",
            "fallback: none",
        ])));
        assert_eq!(
            found,
            vec![
                ".github/workflows/commit.yml:10: the step's `with:` sets `checksum: false`. \
                 Anything but `true`, the action's default, can turn off its check of the tool's \
                 release against the hash that its manifest holds. Leave `checksum` out, or set it \
                 to `true` (ADR 0156)."
                    .to_owned()
            ]
        );
    }

    #[test]
    fn a_with_that_the_check_cannot_read_is_refused() {
        for given in [
            "{tool: cargo-machete@0.10.1, fallback: none}",
            "*inputs",
            "&inputs",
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
}
