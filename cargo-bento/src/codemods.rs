//! The edits that a release asks for and a rule can make: ast-grep's rules
//! with a `fix`, which the program `ast-grep` applies to a project's code.
//!
//! A release's are in `cargo-bento/codemods/<release>/`, one to a file. The
//! guide says what each does, for whoever makes the edit by hand.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use crate::merge::Files;

/// The program that applies a rule.
const PROGRAM: &str = "ast-grep";

/// How to get it.
const INSTALL: &str = "cargo install --locked ast-grep";

/// What came of the rules of the releases that a project passes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Ran {
    /// Those that were applied.
    pub applied: Vec<PathBuf>,
    /// Why the others were not, each with the command that applies it.
    pub waiting: Vec<(String, String)>,
}

/// Applies `rules`, in this order, to the project in `root`.
pub fn run(root: &Path, rules: &[PathBuf]) -> Ran {
    run_with(PROGRAM, root, rules)
}

/// `files` with the edits that `rules` make, which a project got already.
///
/// The files that the older release made of the project get them too, before
/// anything is merged. So an edit that a rule makes, and that the newer
/// release makes in a file of its own as well, is the same change on both
/// sides, however each of them lays out the line.
pub fn in_files(files: Files, rules: &[PathBuf]) -> Result<Files, String> {
    if rules.is_empty() {
        return Ok(files);
    }
    let failed = |err: io::Error| format!("could not apply the release's rules: {err}");
    let folder = tempfile::tempdir().map_err(failed)?;
    for (path, text) in &files {
        let full = folder.path().join(path);
        full.parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(full, text))
            .map_err(failed)?;
    }
    if let Some((why, _)) = run(folder.path(), rules).waiting.into_iter().next() {
        return Err(why);
    }
    files
        .into_keys()
        .map(|path| {
            let text = fs::read_to_string(folder.path().join(&path)).map_err(failed)?;
            Ok((path, text))
        })
        .collect()
}

fn run_with(program: &str, root: &Path, rules: &[PathBuf]) -> Ran {
    let mut ran = Ran::default();
    for rule in rules {
        let done = Command::new(program)
            .args(["scan", "--update-all", "--rule"])
            .arg(rule)
            .arg(".")
            .current_dir(root)
            .output();
        let why = match done {
            Ok(done) if done.status.success() => {
                ran.applied.push(rule.clone());
                continue;
            }
            Ok(done) => {
                let said = String::from_utf8_lossy(&done.stderr);
                let first = said.lines().next().unwrap_or("it says nothing of why");
                format!("{PROGRAM} failed: {}", first.trim_end_matches('.'))
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                format!("{PROGRAM} is not installed. `{INSTALL}` installs it")
            }
            Err(err) => format!("could not run {PROGRAM}: {err}"),
        };
        // A folder's name may have a space in it.
        let command = format!(
            "{PROGRAM} scan --update-all --rule \"{}\" .",
            rule.display()
        );
        ran.waiting.push((why, command));
    }
    ran
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_waits_where_the_program_is_not_there() {
        let here = tempfile::tempdir().expect("a temporary folder");
        let rules = [PathBuf::from("/rules/a.yml"), PathBuf::from("/rules/b.yml")];
        let ran = run_with("no-such-ast-grep", here.path(), &rules);
        assert!(ran.applied.is_empty());
        let why = "ast-grep is not installed. `cargo install --locked ast-grep` installs it";
        assert_eq!(
            ran.waiting,
            ["a", "b"].map(|name| (
                why.to_owned(),
                format!("ast-grep scan --update-all --rule \"/rules/{name}.yml\" .")
            ))
        );
        // Without a rule, no one asks for it.
        assert_eq!(
            run_with("no-such-ast-grep", here.path(), &[]),
            Ran::default()
        );
    }

    #[test]
    fn says_what_the_program_refuses() {
        let here = tempfile::tempdir().expect("a temporary folder");
        let rules = [PathBuf::from("a.yml")];
        let ran = run_with("false", here.path(), &rules);
        assert!(ran.applied.is_empty());
        assert!(ran.waiting[0].0.contains("ast-grep failed"), "{ran:?}");
        let ran = run_with("true", here.path(), &rules);
        assert_eq!((&ran.applied[..], ran.waiting.len()), (&rules[..], 0));
        // One that is there, and that this may not run, needs no installing.
        let folder = here.path().display().to_string();
        let ran = run_with(&folder, here.path(), &rules);
        assert!(ran.applied.is_empty());
        assert!(
            ran.waiting[0].0.starts_with("could not run ast-grep: "),
            "{ran:?}"
        );
    }
}
