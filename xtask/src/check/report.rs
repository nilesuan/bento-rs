//! What `cargo xtask check` says before its checks and after them.

use std::{fmt::Write as _, time::Duration};

use super::{
    CHECKS, LEFT, Left, MAIN, Missing,
    change::Change,
    ci::{Ci, Job},
};
use crate::affected;

/// A check, and how it went.
#[derive(Debug)]
pub(super) struct Row {
    pub name: &'static str,
    /// The commands that it ran, as they are shown: none where it could not.
    pub commands: Vec<String>,
    /// Whether all of them succeeded.
    pub passed: bool,
    /// What kept it, or a part of it, from running.
    pub missing: Option<Missing>,
    pub took: Duration,
}

/// What is checked, and why.
pub(super) fn summary(change: &Change) -> String {
    let Some(base) = change.base else {
        return format!(
            "There is no {MAIN} to compare with, so everything is checked. Pass --base <ref> if \
             releases are built from another branch."
        );
    };
    if change.all {
        return "Everything is checked, as on `main`.".to_owned();
    }
    let files = match change.files.len() {
        0 => {
            return format!(
                "Nothing differs from {base}, so there is nothing to check. Pass --all to check \
                 everything."
            );
        }
        1 => "1 file differs".to_owned(),
        files => format!("{files} files differ"),
    };
    let packages = change.affected.packages.iter().map(String::as_str);
    let packages: Vec<&str> = packages.collect();
    let affects = match packages.as_slice() {
        _ if change.affected.everything => "every package".to_owned(),
        [] => "no package".to_owned(),
        [one] => format!("one package: {one}"),
        some if some.len() <= 8 => format!("{} packages: {}", some.len(), some.join(", ")),
        many => format!("{} packages", many.len()),
    };
    let mut summary = format!("{files} from {base}, which affects {affects}.");
    if change.is_checked_more_by_ci() {
        summary.push_str(" CI checks every package of this change, as --all does here.");
    }
    summary
}

/// How the checks went, what each that did not run takes, what is left to CI,
/// and, last, what came of it all.
pub(super) fn report(change: &Change, rows: &[Row], written: &[&str], lists: bool) -> String {
    let mut out = match rows {
        [] => String::new(),
        _ => format!("\n{}", table(rows, lists)),
    };
    let missing: Vec<(&str, &Missing)> = rows
        .iter()
        .filter_map(|row| Some((row.name, row.missing.as_ref()?)))
        .collect();
    let takes = missing
        .iter()
        .filter_map(|(name, missing)| Some(format!("{name}: {}", missing.takes.as_ref()?)));
    section(&mut out, "To run the rest here:", takes);

    let left = LEFT
        .iter()
        .filter(|left| (left.called_for)(change) && left.is_in(&change.ci))
        .map(|left| format!("{}: {}", left.step.unwrap_or(left.job), left.why));
    section(&mut out, "Left to CI:", left.chain(strangers(&change.ci)));
    let written = written.iter().map(|file| (*file).to_owned());
    section(
        &mut out,
        "Written anew, for you to read before you commit it:",
        written,
    );

    // CI gets what is committed, and this checked what is there.
    let files = change.uncommitted();
    if let Some(first) = files.first() {
        let more = match files.len() - 1 {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let first = affected::printable(first);
        let _ = writeln!(
            out,
            "\nNot committed, so CI will not see it: {first}{more}."
        );
    }

    let failed: Vec<&str> = rows
        .iter()
        .filter(|row| !row.passed)
        .map(|row| row.name)
        .collect();
    let mut verdict = match (failed.as_slice(), missing.len()) {
        _ if lists => "Nothing was run.".to_owned(),
        _ if rows.is_empty() => "Nothing was checked: the change affects no package.".to_owned(),
        ([], 0) => "Everything above passed.".to_owned(),
        ([], 1) => {
            "What ran passed. CI makes the check that did not run, or only in part.".to_owned()
        }
        ([], _) => {
            "What ran passed. CI makes the checks that did not run, or only in part.".to_owned()
        }
        (failed, _) => format!("FAILED: {}.", failed.join(", ")),
    };
    if change.is_checked_more_by_ci() {
        verdict.push_str(
            " CI checks every package of this change, and not only those that it affects: so does \
             --all.",
        );
    }
    let _ = write!(out, "\n{verdict}");
    out
}

/// Adds `lines` to `out`, if there are any, below `title`.
fn section(out: &mut String, title: &str, lines: impl Iterator<Item = String>) {
    let lines: String = lines.map(|line| format!("- {line}\n")).collect();
    if !lines.is_empty() {
        let _ = write!(out, "\n{title}\n{lines}");
    }
}

/// A line for each command: the check's name, how it went and how long it
/// took beside the first, and why it did not run, or not all of it.
fn table(rows: &[Row], lists: bool) -> String {
    let mut lines = vec![[
        "Check".to_owned(),
        "Result".to_owned(),
        if lists { "" } else { "Time" }.to_owned(),
        "Command".to_owned(),
    ]];
    for row in rows {
        let ran = !row.commands.is_empty();
        let result = match (&row.missing, row.passed) {
            _ if !ran => "not run",
            _ if lists => "would run",
            (_, false) => "FAILED",
            (None, true) => "passed",
            (Some(_), true) => "in part",
        };
        let took = match ran && !lists {
            true => format!("{:.1}s", row.took.as_secs_f64()),
            false => String::new(),
        };
        let why = row.missing.as_ref().map(|missing| match ran {
            true => format!("not {}", missing.why),
            false => missing.why.clone(),
        });
        let mut first = [row.name.to_owned(), result.to_owned(), took];
        for command in row.commands.iter().cloned().chain(why) {
            let [name, result, took] = std::mem::take(&mut first);
            lines.push([name, result, took, command]);
        }
    }
    let width = |column: usize| {
        lines
            .iter()
            .map(|line| line[column].len())
            .max()
            .unwrap_or(0)
    };
    let (names, results, times) = (width(0), width(1), width(2));
    let line = |[name, result, took, command]: &[String; 4]| {
        format!("{name:<names$}  {result:<results$}  {took:>times$}  {command}\n")
    };
    lines.iter().map(line).collect()
}

impl Left {
    /// Whether `ci` has the job, and the step.
    pub(super) fn is_in(&self, ci: &Ci) -> bool {
        ci.jobs.iter().any(|job| {
            let has = |name| job.steps.iter().any(|step| step.name == name);
            self.is_of(job) && self.step.is_none_or(has)
        })
    }

    fn is_of(&self, job: &Job) -> bool {
        job.workflow == self.workflow && job.name == self.job
    }
}

/// What CI runs for a change that neither [`CHECKS`] nor [`LEFT`] has: in a
/// project, what it has added. Of a job in which no check is found, such as one
/// that only runs `[ -s report ]`, the job itself.
pub(super) fn strangers(ci: &Ci) -> Vec<String> {
    let known = |command: &str| CHECKS.iter().any(|check| check.ci.contains(&command));
    let mut found = Vec::new();
    for job in &ci.jobs {
        let left = |step: Option<&str>| LEFT.iter().any(|it| it.is_of(job) && it.step == step);
        if left(None) {
            continue;
        }
        let mut says_what_it_checks = false;
        let mut strange = Vec::new();
        for step in &job.steps {
            says_what_it_checks |= !step.commands.is_empty();
            if left(Some(&step.name)) {
                continue;
            }
            strange.extend(step.commands.iter().filter(|it| !known(it)).cloned());
            strange.extend(step.checks_with());
        }
        if !says_what_it_checks && strange.is_empty() {
            strange.push("a job whose checks `cargo xtask check` cannot read".to_owned());
        }
        let what = |it| format!("{}, in {}: {it}", job.name, job.workflow);
        found.extend(strange.into_iter().map(what));
    }
    found
}
