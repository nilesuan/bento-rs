//! What an update tells the person who ran it: what it did to their files,
//! what each release on the way asks of a project, and what is left to do.

use std::{collections::BTreeMap, path::Path};

use crate::{
    lock,
    merge::{Fate, conflicts},
};

/// What writes the descriptions of a project's API again: the tests that
/// compare the API with them.
const SNAPSHOTS: &str =
    "UPDATE_SNAPSHOTS=1 cargo test --package server --test api -- schema openapi built_ins";

/// What takes back all that an update did, in the project's root. Git keeps
/// it, for whoever wants it after all.
const UNDO: &str = "git stash push --include-untracked -- .";

/// What an update did to a project, and what of it is left.
#[derive(Debug, Default)]
pub struct Outcome {
    /// What came of the files that Bento brings.
    pub files: BTreeMap<String, Fate>,
    /// The files that the releases' rules edited.
    pub edited: Vec<String>,
    /// The files that describe the API, where they say something new.
    pub described: Vec<String>,
    /// The rules that were not applied: why, and the command that does it.
    pub rules: Vec<(String, String)>,
    /// Why Cargo has yet to settle the lockfile.
    pub lockfile: Option<String>,
    /// Why the descriptions of the API are not written yet.
    pub snapshots: Option<String>,
    /// Why nothing more was done.
    pub stopped: Option<String>,
}

impl Outcome {
    /// Whether nothing of the update itself is left for a person. What a
    /// release asks for is no part of it.
    pub fn is_whole(&self) -> bool {
        conflicts(&self.files).next().is_none()
            && self.rules.is_empty()
            && self.lockfile.is_none()
            && self.snapshots.is_none()
            && self.stopped.is_none()
    }
}

/// An update, for the person who ran it.
#[derive(Debug)]
pub struct Report<'a> {
    pub root: &'a Path,
    pub name: &'a str,
    /// The release that the project was on, and the one that it is on now.
    pub from: String,
    pub to: String,
    /// What else there is to know, a paragraph for each.
    pub notes: Vec<String>,
    pub outcome: Outcome,
    /// What the guide says of each release on the way, the oldest first.
    pub guide: Vec<String>,
    /// Whether one of them asks a project for something.
    pub asks: bool,
}

impl Report<'_> {
    pub fn text(&self) -> String {
        let Self { name, from, to, .. } = self;
        let mut parts = vec![match &self.outcome.stopped {
            None if from == to => {
                format!("{name} is on {to} again, as its record says. Nothing is committed.")
            }
            None => format!("{name} is on {to} now, and was on {from}. Nothing is committed."),
            Some(why) => format!("the way of {name} from {from} to {to} ended early: {why}"),
        }];
        parts.extend(self.notes.iter().cloned());
        parts.extend(self.files());
        if !self.guide.is_empty() {
            parts.push("What each release on the way asks of a project:".to_owned());
            parts.extend(
                self.guide
                    .iter()
                    .map(|section| section.trim_end().to_owned()),
            );
        }
        parts.push(self.left());
        parts.join("\n\n")
    }

    /// What came of the project's files, a line for each thing that did.
    fn files(&self) -> Option<String> {
        let Outcome {
            files,
            edited,
            described,
            ..
        } = &self.outcome;
        let with = |fate| {
            let found = files.iter().filter(move |(_, it)| **it == fate);
            found.map(|(path, _)| path.clone()).collect::<Vec<_>>()
        };
        let updated = with(Fate::Updated).len() + with(Fate::Raised).len();
        let updated = (updated > 0).then(|| updated.to_string());
        let conflicts = conflicts(files).map(|(path, places)| format!("{path} ({places})"));
        let lines: Vec<String> = [
            ("updated", updated.into_iter().collect()),
            ("merged with your own changes", with(Fate::Merged)),
            ("edited by the releases' rules", edited.clone()),
            ("new", with(Fate::Added)),
            ("gone", with(Fate::Removed)),
            (
                "kept, since you changed what Bento has no more",
                with(Fate::Kept),
            ),
            (
                "still deleted, though Bento changed them",
                with(Fate::StaysDeleted),
            ),
            ("not merged, since yours are no texts", with(Fate::NotText)),
            ("your API as it is now", described.clone()),
            ("in conflict, in so many places", conflicts.collect()),
        ]
        .into_iter()
        .filter(|(_, paths)| !paths.is_empty())
        .map(|(what, paths)| format!("  {what}: {}", paths.join(", ")))
        .collect();
        (!lines.is_empty()).then(|| format!("Its files:\n{}", lines.join("\n")))
    }

    /// What is left to do, in the order that it can be done in.
    fn left(&self) -> String {
        let Outcome {
            files,
            rules,
            lockfile,
            snapshots,
            stopped,
            ..
        } = &self.outcome;
        let undo = format!("in {}:\n     {UNDO}", self.root.display());
        if stopped.is_some() {
            return format!("Take back what it did so far, then run it again, {undo}");
        }

        let mut steps = Vec::new();
        let conflicts: Vec<&str> = conflicts(files).map(|(path, _)| path).collect();
        if !conflicts.is_empty() {
            steps.push(format!(
                "Settle the conflicts in {}. Git's marks show, at each, what you have, what \
                 Bento had, and what it has now.",
                conflicts.join(", ")
            ));
        }
        for (nth, (why, command)) in rules.iter().enumerate() {
            // One reason may stand for all of them.
            if nth == 0 || rules[nth - 1].0 != *why {
                steps.push(format!("Apply the releases' rules. {why}. Then run:"));
            }
            if let Some(step) = steps.last_mut() {
                step.push_str(&format!("\n     {command}"));
            }
        }
        if let Some(why) = lockfile {
            steps.push(format!(
                "Have Cargo settle the lockfile: {why}.\n     {}",
                lock::SETTLE
            ));
        }
        if self.asks {
            steps.push("Make the edits that the releases ask for, above.".to_owned());
        }
        if let Some(why) = snapshots {
            steps.push(format!(
                "Write what describes your API again, once the project compiles: {why}.\n     \
                 {SNAPSHOTS}"
            ));
        }
        steps.push(
            "Run the checks that README.md lists, `cargo test --workspace` first.".to_owned(),
        );
        steps.push("Read `git diff` and the new files, and commit all of it.".to_owned());
        let steps: Vec<String> = steps
            .iter()
            .enumerate()
            .map(|(nth, step)| format!("  {}. {step}", nth + 1))
            .collect();
        format!(
            "What is left to do:\n{}\n\nTo take it all back instead, {undo}",
            steps.join("\n")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(outcome: Outcome) -> Report<'static> {
        Report {
            root: Path::new("/work/shop"),
            name: "shop",
            from: "Bento v0.5.0".to_owned(),
            to: "Bento v0.6.0".to_owned(),
            notes: Vec::new(),
            outcome,
            guide: Vec::new(),
            asks: false,
        }
    }

    fn files(files: &[(&str, Fate)]) -> BTreeMap<String, Fate> {
        let files = files.iter();
        files
            .map(|(path, fate)| ((*path).to_owned(), *fate))
            .collect()
    }

    #[test]
    fn a_clean_update_leaves_the_checks_and_the_commit() {
        let outcome = Outcome {
            files: files(&[
                ("a", Fate::Updated),
                ("b", Fate::Raised),
                ("c", Fate::Merged),
                ("d", Fate::Added),
                ("e", Fate::Removed),
            ]),
            described: vec!["server/openapi.json".to_owned()],
            ..Outcome::default()
        };
        assert!(outcome.is_whole());
        assert_eq!(
            report(outcome).text(),
            "shop is on Bento v0.6.0 now, and was on Bento v0.5.0. Nothing is committed.\n\n\
             Its files:\n  \
             updated: 2\n  \
             merged with your own changes: c\n  \
             new: d\n  \
             gone: e\n  \
             your API as it is now: server/openapi.json\n\n\
             What is left to do:\n  \
             1. Run the checks that README.md lists, `cargo test --workspace` first.\n  \
             2. Read `git diff` and the new files, and commit all of it.\n\n\
             To take it all back instead, in /work/shop:\n     \
             git stash push --include-untracked -- ."
        );
    }

    #[test]
    fn says_what_waits_in_the_order_that_it_can_be_done_in() {
        let rule = |why: &str, name: &str| (why.to_owned(), format!("ast-grep {name}"));
        let outcome = Outcome {
            files: files(&[
                ("Cargo.toml", Fate::Conflicted(1)),
                ("README.md", Fate::Conflicted(2)),
                ("old", Fate::Kept),
                ("gone", Fate::StaysDeleted),
            ]),
            rules: vec![
                rule("it is not there", "a"),
                rule("it is not there", "b"),
                rule("no", "c"),
            ],
            lockfile: Some("one".to_owned()),
            snapshots: Some("two".to_owned()),
            ..Outcome::default()
        };
        assert!(!outcome.is_whole());
        let mut report = report(outcome);
        report.notes.push("A note.".to_owned());
        report.guide.push("## 0.6.0\n\nIt asks.\n".to_owned());
        report.asks = true;
        let text = report.text();
        let at = |part: &str| text.find(part).unwrap_or_else(|| panic!("{part}: {text}"));
        let parts = [
            "A note.",
            "kept, since you changed what Bento has no more: old\n",
            "still deleted, though Bento changed them: gone\n",
            "in conflict, in so many places: Cargo.toml (1), README.md (2)\n",
            "\n\n## 0.6.0\n\nIt asks.\n\n",
            "1. Settle the conflicts in Cargo.toml, README.md.",
            "2. Apply the releases' rules. it is not there. Then run:\n     ast-grep a\n     \
             ast-grep b\n",
            "3. Apply the releases' rules. no. Then run:\n     ast-grep c\n",
            "4. Have Cargo settle the lockfile: one.\n     cargo update --workspace\n",
            "5. Make the edits",
            "6. Write what describes your API again, once the project compiles: two.",
            "7. Run the checks",
            "8. Read `git diff`",
        ];
        let places: Vec<usize> = parts.iter().map(|part| at(part)).collect();
        assert!(places.is_sorted(), "{text}");
    }

    #[test]
    fn what_ended_early_is_to_be_taken_back() {
        let outcome = Outcome {
            stopped: Some("the disk is full".to_owned()),
            ..Outcome::default()
        };
        assert!(!outcome.is_whole());
        let text = report(outcome).text();
        assert!(text.contains("ended early: the disk is full"), "{text}");
        assert!(text.contains("Take back what it did so far"), "{text}");
        assert!(!text.contains("commit"), "{text}");
        // Of files that it did nothing to, there is nothing to say.
        assert!(!text.contains("Its files"), "{text}");
    }

    #[test]
    fn a_manifest_that_named_another_release_is_back_on_its_own() {
        let mut report = report(Outcome::default());
        report.from.clone_from(&report.to);
        assert!(
            report
                .text()
                .starts_with("shop is on Bento v0.6.0 again, as its record says.")
        );
    }
}
