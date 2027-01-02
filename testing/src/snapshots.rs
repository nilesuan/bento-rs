//! The files that say what a program's API is, committed so that each change
//! to it shows up in review.

use std::path::Path;

/// What the tests do with a snapshot that is not what the code makes.
#[derive(Clone, Copy)]
struct Run {
    /// `UPDATE_SNAPSHOTS` is set: they write it anew.
    updates: bool,
    /// `CI` is set, as CI services do: they write none that is missing,
    /// which nobody would commit there.
    in_ci: bool,
}

/// Has the snapshot at `path` hold `current`: writes it where it was asked
/// to, or where there is none yet, as in a new project. Otherwise fails
/// unless it holds `current` already, with `out_of_date`, which ends before
/// the command to run, `update`.
pub(crate) fn check(path: &Path, current: &str, update: &str, out_of_date: &str) {
    let is_set = |variable| std::env::var_os(variable).is_some();
    let run = Run {
        updates: is_set("UPDATE_SNAPSHOTS"),
        in_ci: is_set("CI"),
    };
    let holds = holds(path, current, run);
    assert!(
        path.exists(),
        "{} is missing, and CI writes none. Run on your machine\n\n    {update}\n\nand commit the \
         file.",
        path.display()
    );
    assert!(
        holds,
        "{out_of_date}\n\n    {update}\n\nand commit the updated file."
    );
}

/// Whether the snapshot at `path` holds `current`, once `run` has written
/// what it writes.
fn holds(path: &Path, current: &str, run: Run) -> bool {
    let is_new = !path.exists();
    if run.updates || (is_new && !run.in_ci) {
        std::fs::write(path, current)
            .unwrap_or_else(|err| panic!("cannot write {}: {err}", path.display()));
        return true;
    }
    std::fs::read_to_string(path).is_ok_and(|committed| committed == current)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCALLY: Run = Run {
        updates: false,
        in_ci: false,
    };
    const IN_CI: Run = Run {
        in_ci: true,
        ..LOCALLY
    };
    const UPDATING: Run = Run {
        updates: true,
        ..LOCALLY
    };

    #[test]
    fn a_snapshot_that_differs_fails_until_it_is_written_anew() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("schema.graphql");
        std::fs::write(&path, "old").expect("written");

        for run in [LOCALLY, IN_CI] {
            assert!(!holds(&path, "new", run));
            assert!(holds(&path, "old", run), "it was not written");
        }
        assert!(holds(&path, "new", UPDATING));
        assert!(holds(&path, "new", IN_CI));
    }

    #[test]
    fn a_snapshot_that_is_missing_is_written_but_in_ci() {
        let folder = tempfile::tempdir().expect("a folder");
        let path = folder.path().join("schema.graphql");

        assert!(!holds(&path, "new", IN_CI));
        assert!(!path.exists(), "CI writes none");
        assert!(holds(&path, "new", LOCALLY));
        assert!(holds(&path, "new", IN_CI));
    }
}
