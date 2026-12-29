//! What git knows of a project, and of Bento's releases.

use std::path::Path;

/// What git prints for `words` in `root`, or what it says is wrong.
pub fn git(root: &Path, words: &[&str]) -> Result<String, String> {
    let output = checks::git_command(root)
        .args(words)
        // Of a repository that is not there, GitHub asks who wants to know.
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|err| format!("could not run git: {err}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// The files of the project in `root` that differ from what is committed,
/// those that git knows nothing of among them, by their path from there.
pub fn uncommitted(root: &Path) -> Result<Vec<String>, String> {
    // Git names them from the root of its repository, of which the project
    // may be a folder.
    let folder = git(root, &["rev-parse", "--show-prefix"])?;
    let folder = folder.trim_end_matches('\n');
    let listed = git(
        root,
        &[
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--",
            ".",
        ],
    )?;
    Ok(listed
        .split('\0')
        // Two letters that say what happened to it, and a space.
        .filter_map(|line| line.get(3..))
        .map(|path| path.strip_prefix(folder).unwrap_or(path).to_owned())
        .collect())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn lists_what_is_not_committed_from_the_projects_root() {
        let repository = tempfile::tempdir().expect("a temporary folder");
        let root = repository.path().join("api");
        fs::create_dir_all(root.join("a folder")).expect("make the folders");
        let refused = uncommitted(&root).expect_err("no repository");
        assert!(refused.contains("not a git repository"), "{refused}");

        let run = |words: &[&str]| git(&root, words).expect("git does it");
        run(&["init", "--quiet"]);
        for (path, text) in [("kept.txt", "a"), ("gone.txt", "a"), ("changed.txt", "a")] {
            fs::write(root.join(path), text).expect("write the file");
        }
        run(&["add", "."]);
        let who = ["-c", "user.name=A", "-c", "user.email=a@example.com"];
        run(&[&who[..], &["commit", "--quiet", "-m", "It"]].concat());
        assert_eq!(uncommitted(&root), Ok(Vec::new()));

        fs::remove_file(root.join("gone.txt")).expect("remove the file");
        fs::write(root.join("changed.txt"), "b").expect("write the file");
        fs::write(root.join("a folder/ünew.txt"), "a").expect("write the file");
        fs::write(repository.path().join("beside.txt"), "a").expect("write the file");
        let mut found = uncommitted(&root).expect("a list");
        found.sort();
        assert_eq!(found, ["a folder/ünew.txt", "changed.txt", "gone.txt"]);
    }
}
