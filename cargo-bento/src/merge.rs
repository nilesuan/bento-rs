//! Brings what a newer release changes in a project's files into the
//! project's own, which may have changed since, three ways, as git merges two
//! branches: what one side changed is taken, and where both did, git's marks
//! show the two, for a person to settle.
//!
//! See [ADR 0204](../../docs/adr/0204-update-a-project-by-a-three-way-merge.md).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
};

/// Files by their path from the project's root, with `/` between folders.
pub type Files = BTreeMap<String, String>;

/// What came of a file that the older release has, or the newer one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// It is new in the release, and in the project now.
    Added,
    /// The project had it as the older release has it, and has the newer now.
    Updated,
    /// Both changed it, and both changes are in it.
    Merged,
    /// Both changed the same lines, in this many places, where git's marks
    /// show the two.
    Conflicted(usize),
    /// The release has it no more, nor has the project.
    Removed,
    /// The release has it no more, but the project changed it: it stays.
    Kept,
    /// The project deleted it before, and the release changes it.
    StaysDeleted,
    /// The project has something else than a text there, such as a link or an
    /// image, and the release changes it: it stays.
    NotText,
    /// The release changes nothing in it but its own name.
    Raised,
}

/// Brings into the project in `root` what `theirs`, the files of a newer
/// release, changes of `base`, those of the release that the project has, and
/// says what came of each file that it touched, or that someone should know
/// of. `raise` has a file name the newer release where it names the older.
/// `names` are the two releases', for git's marks.
///
/// Nothing is written before every file is merged.
pub fn merge(
    root: &Path,
    base: &Files,
    theirs: &Files,
    raise: &dyn Fn(&str, &str) -> String,
    names: [&str; 2],
) -> Result<BTreeMap<String, Fate>, String> {
    let paths: BTreeSet<&String> = base.keys().chain(theirs.keys()).collect();
    let mut fates = BTreeMap::new();
    let mut written = Vec::new();
    let mut removed = Vec::new();
    for path in paths {
        let base = base.get(path).map(|text| raise(path, text));
        let theirs = theirs.get(path);
        let changed = theirs != base.as_ref();
        let ours = Ours::read(root, path)?;

        let (now, crlf) = match &ours {
            Ours::Missing => {
                match (theirs, &base) {
                    (Some(theirs), None) => {
                        written.push((path, theirs.clone()));
                        fates.insert(path.clone(), Fate::Added);
                    }
                    (Some(_), Some(_)) if changed => {
                        fates.insert(path.clone(), Fate::StaysDeleted);
                    }
                    _ => {}
                }
                continue;
            }
            Ours::Other => {
                if changed {
                    fates.insert(path.clone(), Fate::NotText);
                }
                continue;
            }
            Ours::Text { text, crlf } => (text, *crlf),
        };
        let ours = raise(path, now);

        let (merged, fate) = match (&base, theirs) {
            (_, Some(theirs)) if ours == *theirs => (ours, Fate::Updated),
            (_, Some(_)) if !changed => (ours, Fate::Raised),
            (Some(base), Some(theirs)) if ours == *base => (theirs.clone(), Fate::Updated),
            (base, Some(theirs)) => {
                let base = base.as_deref().unwrap_or_default();
                let (merged, conflicts) = three_ways([&ours, base, theirs], names)?;
                let fate = match conflicts {
                    0 => Fate::Merged,
                    conflicts => Fate::Conflicted(conflicts),
                };
                (merged, fate)
            }
            (Some(base), None) if ours == *base => {
                removed.push(path);
                fates.insert(path.clone(), Fate::Removed);
                continue;
            }
            (_, None) => (ours, Fate::Kept),
        };
        if merged != *now {
            let text = if crlf {
                merged.replace('\n', "\r\n")
            } else {
                merged
            };
            written.push((path, text));
            let fate = if changed { fate } else { Fate::Raised };
            fates.insert(path.clone(), fate);
        } else if fate == Fate::Kept {
            fates.insert(path.clone(), fate);
        }
    }
    for path in removed {
        remove(root, path)?;
    }
    for (path, text) in written {
        write(root, path, &text)?;
    }
    Ok(fates)
}

/// The files of `fates` that are in conflict, and in how many places each is.
pub fn conflicts(fates: &BTreeMap<String, Fate>) -> impl Iterator<Item = (&str, usize)> {
    fates.iter().filter_map(|(path, fate)| match fate {
        Fate::Conflicted(places) => Some((path.as_str(), *places)),
        _ => None,
    })
}

/// A file of the project as it is now.
enum Ours {
    Missing,
    /// Text, with `\n` at the end of each line, whichever end it has there.
    Text {
        text: String,
        crlf: bool,
    },
    /// What is no text, such as an image, a folder, or a link to another
    /// file, which is not this one's to change.
    Other,
}

impl Ours {
    fn read(root: &Path, path: &str) -> Result<Self, String> {
        let full = root.join(path);
        if fs::symlink_metadata(&full).is_ok_and(|it| it.is_symlink()) {
            return Ok(Self::Other);
        }
        let bytes = match fs::read(&full) {
            Ok(bytes) => bytes,
            Err(err) => {
                return match err.kind() {
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => Ok(Self::Missing),
                    io::ErrorKind::IsADirectory => Ok(Self::Other),
                    _ => Err(format!("could not read {}: {err}", full.display())),
                };
            }
        };
        // git takes a zero for a sign of the same.
        let Some(text) = String::from_utf8(bytes)
            .ok()
            .filter(|it| !it.contains('\0'))
        else {
            return Ok(Self::Other);
        };
        let crlf = text.contains("\r\n") && !text.replace("\r\n", "").contains('\n');
        let text = if crlf {
            text.replace("\r\n", "\n")
        } else {
            text
        };
        Ok(Self::Text { text, crlf })
    }
}

/// `ours` with what `theirs` changes of `base`, and in how many places both
/// changed the same lines. Git's marks show the three there, `base` too, or
/// no one could tell from them what the release changed. `older` and `newer`
/// are what they call the last two.
fn three_ways(
    [ours, base, theirs]: [&str; 3],
    [older, newer]: [&str; 2],
) -> Result<(String, usize), String> {
    let failed = |err: io::Error| format!("could not merge a file: {err}");
    let folder = tempfile::tempdir().map_err(failed)?;
    for (name, text) in [("ours", ours), ("base", base), ("theirs", theirs)] {
        fs::write(folder.path().join(name), text).map_err(failed)?;
    }
    let output = checks::git_command(folder.path())
        .args(["merge-file", "-p", "--diff3"])
        .args(["-L", "this project", "-L", older, "-L", newer])
        .args(["ours", "base", "theirs"])
        .output()
        .map_err(|err| format!("could not run git: {err}"))?;
    // How many conflicts there are, 127 at the most, or what is negative and
    // so 128 or more for an error.
    let conflicts = output.status.code().filter(|code| *code < 128);
    let merged = String::from_utf8(output.stdout).ok();
    match (conflicts, merged) {
        (Some(conflicts), Some(merged)) => Ok((merged, usize::try_from(conflicts).unwrap_or(127))),
        _ => Err(format!(
            "git could not merge a file: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )),
    }
}

/// Writes the file at `path`, whose mode stays if it is there.
fn write(root: &Path, path: &str, text: &str) -> Result<(), String> {
    let full = root.join(path);
    full.parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&full, text))
        .map_err(|err| format!("could not write {}: {err}", full.display()))
}

/// Removes the file at `path`, and each folder that it leaves empty.
fn remove(root: &Path, path: &str) -> Result<(), String> {
    let full = root.join(path);
    fs::remove_file(&full).map_err(|err| format!("could not remove {}: {err}", full.display()))?;
    for folder in Path::new(path).ancestors().skip(1) {
        let empty = !folder.as_os_str().is_empty() && fs::remove_dir(root.join(folder)).is_ok();
        if !empty {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 2] = ["Bento 1.0.0", "Bento 1.1.0"];

    fn files(files: &[(&str, &str)]) -> Files {
        files
            .iter()
            .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
            .collect()
    }

    /// A project of `ours`, merged, with what came of each file.
    fn merged(
        ours: &[(&str, &str)],
        base: &[(&str, &str)],
        theirs: &[(&str, &str)],
    ) -> (tempfile::TempDir, BTreeMap<String, Fate>) {
        let root = tempfile::tempdir().expect("a temporary folder");
        for (path, text) in ours {
            write(root.path(), path, text).expect("write the file");
        }
        let raise = |_: &str, text: &str| text.replace("1.0.0", "1.1.0");
        let fates = merge(root.path(), &files(base), &files(theirs), &raise, NAMES);
        (root, fates.expect("a merge"))
    }

    /// What one file becomes, `None` for one that is gone.
    fn one(ours: Option<&str>, base: Option<&str>, theirs: Option<&str>) -> (String, Option<Fate>) {
        let file = |text: Option<&'static str>| text.map(|text| ("a/b.txt", text));
        let leak = |text: Option<&str>| text.map(|text| &*String::from(text).leak());
        let of = |text: Option<&str>| file(leak(text)).into_iter().collect::<Vec<_>>();
        let (root, fates) = merged(&of(ours), &of(base), &of(theirs));
        let there = fs::read_to_string(root.path().join("a/b.txt"));
        let there = there.unwrap_or_else(|_| "gone".to_owned());
        (there, fates.get("a/b.txt").copied())
    }

    #[test]
    fn takes_what_the_release_changes_where_the_project_changed_nothing() {
        let (old, new) = (Some("one\ntwo\n"), Some("one\n2\n"));
        assert_eq!(one(old, old, new), ("one\n2\n".into(), Some(Fate::Updated)));
        assert_eq!(one(None, None, new), ("one\n2\n".into(), Some(Fate::Added)));
        assert_eq!(one(old, old, None), ("gone".into(), Some(Fate::Removed)));
    }

    #[test]
    fn keeps_what_the_project_changed_where_the_release_changed_nothing() {
        let old = Some("one\ntwo\n");
        let own = Some("one\nmine\n");
        assert_eq!(one(own, old, old), ("one\nmine\n".into(), None));
        assert_eq!(one(None, old, old), ("gone".into(), None));
        // Nor is there anything to say of a change that both made.
        let new = Some("one\n2\n");
        assert_eq!(one(new, old, new), ("one\n2\n".into(), None));
        assert_eq!(one(new, None, new), ("one\n2\n".into(), None));
        assert_eq!(one(None, old, None), ("gone".into(), None));
    }

    #[test]
    fn merges_what_both_changed() {
        let old = "one\ntwo\nthree\nfour\nfive\n";
        let own = old.replace("one", "mine");
        let new = old.replace("five", "5");
        assert_eq!(
            one(Some(&own), Some(old), Some(&new)),
            ("mine\ntwo\nthree\nfour\n5\n".to_owned(), Some(Fate::Merged))
        );
        let new = old.replace("one", "theirs");
        assert_eq!(
            one(Some(&own), Some(old), Some(&new)),
            (
                "<<<<<<< this project\nmine\n||||||| Bento 1.0.0\none\n=======\ntheirs\n\
                 >>>>>>> Bento 1.1.0\ntwo\nthree\nfour\nfive\n"
                    .to_owned(),
                Some(Fate::Conflicted(1))
            )
        );
        // Two files of the same name, that know nothing of each other.
        assert_eq!(
            one(Some("mine\n"), None, Some("theirs\n")),
            (
                "<<<<<<< this project\nmine\n||||||| Bento 1.0.0\n=======\ntheirs\n\
                 >>>>>>> Bento 1.1.0\n"
                    .to_owned(),
                Some(Fate::Conflicted(1))
            )
        );
    }

    #[test]
    fn a_file_that_one_side_deleted_is_named_where_the_other_changed_it() {
        let (old, new) = (Some("one\n"), Some("2\n"));
        assert_eq!(
            one(None, old, new),
            ("gone".into(), Some(Fate::StaysDeleted))
        );
        assert_eq!(
            one(Some("mine\n"), old, None),
            ("mine\n".into(), Some(Fate::Kept))
        );
    }

    /// The name of a release conflicts with nothing: it changes first, on
    /// both sides.
    #[test]
    fn a_line_that_names_the_release_never_conflicts() {
        let old = "on 1.0.0\n";
        let new = "on 1.1.0\n";
        assert_eq!(
            one(Some("on 1.0.0\nmine\n"), Some(old), Some(new)),
            ("on 1.1.0\nmine\n".into(), Some(Fate::Raised))
        );
        assert_eq!(
            one(Some(old), Some(old), Some(new)),
            (new.into(), Some(Fate::Raised))
        );
        assert_eq!(
            one(Some(old), Some(old), Some("on 1.1.0\nmore\n")),
            ("on 1.1.0\nmore\n".into(), Some(Fate::Updated))
        );
        // What the project deleted stays so, and only a change is worth a word.
        assert_eq!(one(None, Some(old), Some(new)), ("gone".into(), None));
    }

    #[test]
    fn keeps_the_ends_of_the_lines_and_of_the_file() {
        let old = "one\ntwo\nthree\nfour";
        let new = "one\ntwo\nthree\nfour\nfive";
        let own = "1\r\ntwo\r\nthree\r\nfour";
        assert_eq!(
            one(Some("one\r\ntwo\r\nthree\r\nfour"), Some(old), Some(new)),
            (
                "one\r\ntwo\r\nthree\r\nfour\r\nfive".into(),
                Some(Fate::Updated)
            )
        );
        assert_eq!(
            one(Some(own), Some(old), Some("one\ntwo\nthree\n4")),
            ("1\r\ntwo\r\nthree\r\n4".into(), Some(Fate::Merged))
        );
        // One that mixes them is as it is, line by line.
        let mixed = "1\r\ntwo\nthree\nfour";
        assert_eq!(one(Some(mixed), Some(old), Some(old)), (mixed.into(), None));
        assert_eq!(
            one(Some(mixed), Some(old), Some("one\ntwo\nthree\n4")),
            ("1\r\ntwo\nthree\n4".into(), Some(Fate::Merged))
        );
    }

    #[cfg(unix)]
    #[test]
    fn keeps_the_mode_of_a_file() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().expect("a temporary folder");
        let path = root.path().join("run.sh");
        fs::write(&path, "one\n").expect("write the file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("make it a program");
        let (base, theirs) = (files(&[("run.sh", "one\n")]), files(&[("run.sh", "2\n")]));
        let raise = |_: &str, text: &str| text.to_owned();
        merge(root.path(), &base, &theirs, &raise, NAMES).expect("a merge");
        let mode = fs::metadata(&path).expect("the file").permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(fs::read_to_string(&path).expect("the file"), "2\n");
    }

    #[test]
    fn a_folder_goes_with_its_last_file() {
        let old = [("a/b/c.txt", "one\n"), ("a/d.txt", "one\n")];
        let (root, _) = merged(&[old[0], old[1], ("a/own.txt", "mine\n")], &old, &[]);
        assert!(!root.path().join("a/b").exists());
        assert!(root.path().join("a/own.txt").exists());
        for old in [&old[..], &old[..1]] {
            let (root, _) = merged(old, old, &[]);
            assert!(!root.path().join("a").exists(), "{old:?}");
            assert!(root.path().exists());
        }
    }

    /// Such as a `CLAUDE.md` that is one to `AGENTS.md`.
    #[cfg(unix)]
    #[test]
    fn a_link_stays_and_so_does_what_it_leads_to() {
        let root = tempfile::tempdir().expect("a temporary folder");
        fs::write(root.path().join("a"), "one\n").expect("write the file");
        std::os::unix::fs::symlink("a", root.path().join("b")).expect("make a link");
        let (base, theirs) = (files(&[("b", "one\n")]), files(&[("b", "2\n")]));
        let raise = |_: &str, text: &str| text.to_owned();
        let fates = merge(root.path(), &base, &theirs, &raise, NAMES).expect("a merge");
        assert_eq!(fates.get("b"), Some(&Fate::NotText));
        let text = fs::read_to_string(root.path().join("a")).expect("the file");
        assert_eq!(text, "one\n");
    }

    #[test]
    fn what_is_no_text_stays() {
        let root = tempfile::tempdir().expect("a temporary folder");
        fs::write(root.path().join("a"), [0xff, 0xfe]).expect("write the file");
        fs::write(root.path().join("b"), "one\0").expect("write the file");
        fs::create_dir(root.path().join("c")).expect("make a folder");
        let (base, theirs) = (
            files(&[("a", "one\n"), ("b", "one\n"), ("c", "one\n")]),
            files(&[("a", "2\n"), ("b", "2\n"), ("c", "2\n")]),
        );
        let raise = |_: &str, text: &str| text.to_owned();
        let fates = merge(root.path(), &base, &theirs, &raise, NAMES).expect("a merge");
        assert_eq!(fates.into_values().collect::<Vec<_>>(), [Fate::NotText; 3]);
    }
}
