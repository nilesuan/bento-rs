//! The instructions for coding agents: `AGENTS.md` at the root, for the
//! whole repository, and in each folder that has rules of its own, for that
//! folder ([ADR 0031](../../docs/adr/0031-instructions-per-folder.md)).
//!
//! Tools load these files in different ways, so the check keeps them in a
//! shape that each of them reads:
//!
//! - Claude Code reads `CLAUDE.md` files. Where a folder or one above it
//!   has a `CLAUDE.md`, as the root does, it skips `AGENTS.md`. So each
//!   `AGENTS.md` has a `CLAUDE.md` beside it that imports it, and each
//!   `CLAUDE.md` an `AGENTS.md` beside it, where the instructions go.
//! - Codex loads the files from the root down to the folder it starts in,
//!   and other tools load a folder's file only some of the time. So the
//!   root's file links to every other one, and each links back to it.
//! - Codex stops reading at 32 KiB, its default: the files from the root
//!   down to any folder fit in that, together.

use std::{
    fs,
    path::{Component, Path},
};

/// The instructions that every agent reads.
pub const AGENTS: &str = "AGENTS.md";

/// Claude Code's file, which imports the `AGENTS.md` beside it.
pub const CLAUDE: &str = "CLAUDE.md";

/// The line of a `CLAUDE.md` that imports the `AGENTS.md` beside it.
const IMPORT: &str = "@AGENTS.md";

/// How many bytes Codex reads, by default, of the files on its way from the
/// root to the folder it works in (`project_doc_max_bytes`).
pub const BUDGET: usize = 32 * 1024;

/// Folders that hold no instructions of this repository's: what git and
/// the build write.
const SKIPPED: &[&str] = &[".git", "target", "node_modules"];

/// An instruction file: its path from the root, with `/` between folders,
/// and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub text: String,
}

/// Checks the instruction files under `root`. Returns one message per
/// problem; each says how to fix it.
pub fn check(root: &Path) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    collect(root, Path::new(""), &mut files)?;
    Ok(problems(&files))
}

/// Adds the instruction files in `dir`, relative to `root`, and in the
/// folders below it, to `files`. A folder that has a `.git` of its own is
/// another checkout, such as a worktree, and is skipped.
fn collect(root: &Path, dir: &Path, files: &mut Vec<File>) -> Result<(), String> {
    let full = root.join(dir);
    let unreadable = |err: std::io::Error| format!("could not read {}: {err}", full.display());
    let mut entries = fs::read_dir(&full)
        .map_err(unreadable)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(unreadable)?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = dir.join(&name);
        // Does not follow links: a link is neither, and is skipped.
        let kind = entry.file_type().map_err(unreadable)?;
        if kind.is_dir() {
            let another_checkout = root.join(&relative).join(".git").exists();
            if !SKIPPED.contains(&name.as_str()) && !another_checkout {
                collect(root, &relative, files)?;
            }
        } else if kind.is_file() && (name == AGENTS || name == CLAUDE) {
            let text = fs::read_to_string(entry.path())
                .map_err(|err| format!("could not read {}: {err}", entry.path().display()))?;
            files.push(File {
                path: slashed(&relative),
                text,
            });
        }
    }
    Ok(())
}

/// What is wrong with `files`, every instruction file of a repository.
pub fn problems(files: &[File]) -> Vec<String> {
    let mut problems = Vec::new();
    let named = |name: &str| -> Vec<&File> {
        files
            .iter()
            .filter(|file| file_name(&file.path) == name)
            .collect()
    };
    let agents = named(AGENTS);
    let find = |path: &str| files.iter().find(|file| file.path == path);

    for file in &agents {
        let beside = beside(&file.path, CLAUDE);
        match find(&beside) {
            None => problems.push(format!(
                "{path} has no {CLAUDE} beside it, so Claude Code never reads it. Add {beside} \
                 holding the line `{IMPORT}`.",
                path = file.path,
            )),
            Some(claude) if !imports(claude) => problems.push(format!(
                "{beside} does not import the {AGENTS} beside it, so Claude Code never reads \
                 {path}. Add the line `{IMPORT}` to it.",
                path = file.path,
            )),
            Some(_) => {}
        }
    }
    for file in named(CLAUDE) {
        let beside = beside(&file.path, AGENTS);
        if find(&beside).is_none() {
            problems.push(format!(
                "{path} has no {AGENTS} beside it. Instructions go in an {AGENTS}, which every \
                 agent reads, and a {CLAUDE} only imports it: move the text to {beside}, and \
                 leave the line `{IMPORT}` in {path}.",
                path = file.path,
            ));
        }
    }

    match find(AGENTS) {
        Some(root) => problems.extend(links(root, &agents)),
        None if !agents.is_empty() => problems.push(format!(
            "There is no {AGENTS} at the root, which applies everywhere and lists the others. \
             Add one."
        )),
        None => {}
    }

    for file in &agents {
        let mut on_the_way: Vec<&File> = agents
            .iter()
            .copied()
            .filter(|other| holds(folder(&other.path), folder(&file.path)))
            .collect();
        on_the_way.sort_by_key(|other| other.path.matches('/').count());
        let total: usize = on_the_way.iter().map(|other| other.text.len()).sum();
        if total > BUDGET {
            let sizes: Vec<String> = on_the_way
                .iter()
                .map(|other| format!("{} {}", other.path, other.text.len()))
                .collect();
            problems.push(format!(
                "The {AGENTS} files from the root down to {path} hold {total} bytes together \
                 ({sizes}). Codex stops reading at {BUDGET} bytes by default, so it would miss \
                 the end of {path}, the part written for that folder. Move what only one folder \
                 needs into that folder's {AGENTS}, or say it in fewer words.",
                path = file.path,
                sizes = sizes.join(", "),
            ));
        }
    }
    problems
}

/// That the root's file links to every other `AGENTS.md`, and only to
/// those that exist, and that each of them links back to it.
fn links(root: &File, agents: &[&File]) -> Vec<String> {
    let mut problems = Vec::new();
    let targets = link_targets(&root.text);
    for file in agents.iter().filter(|file| file.path != AGENTS) {
        if !targets.contains(&file.path.as_str()) {
            problems.push(format!(
                "The root's {AGENTS} does not link to {path}, so an agent that reads only the \
                 root never learns of it. Add a row for it to the root's \"Where things are\".",
                path = file.path,
            ));
        }
        let up = format!("{}{AGENTS}", "../".repeat(file.path.matches('/').count()));
        if !link_targets(&file.text).contains(&up.as_str()) {
            problems.push(format!(
                "{path} does not link to the root's {AGENTS}, so a tool that reads only the \
                 nearest file misses the rules that apply everywhere. Say at its top that it \
                 adds to [the root's {AGENTS}]({up}).",
                path = file.path,
            ));
        }
    }
    for target in targets {
        let missing = !agents.iter().any(|file| file.path == target);
        if file_name(target) == AGENTS && target != AGENTS && missing {
            problems.push(format!(
                "The root's {AGENTS} links to {target}, which does not exist. Remove the link, \
                 or write the file."
            ));
        }
    }
    problems
}

/// The targets of the Markdown links in `text`, without a leading `./` or
/// a `#` anchor.
fn link_targets(text: &str) -> Vec<&str> {
    text.split("](")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .map(|target| target.split('#').next().unwrap_or(target))
        .map(|target| target.strip_prefix("./").unwrap_or(target))
        .collect()
}

fn imports(claude: &File) -> bool {
    claude.text.lines().any(|line| line.trim() == IMPORT)
}

/// The file called `name` in the folder of `path`.
fn beside(path: &str, name: &str) -> String {
    match folder(path) {
        "" => name.to_owned(),
        folder => format!("{folder}/{name}"),
    }
}

/// The folder of `path`: `""` for the root.
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Whether `outer` is `inner`, or a folder above it.
fn holds(outer: &str, inner: &str) -> bool {
    outer.is_empty()
        || inner == outer
        || inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn slashed(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> File {
        File {
            path: path.to_owned(),
            text: text.to_owned(),
        }
    }

    /// A root and a folder whose files are all as they should be.
    fn sound() -> Vec<File> {
        vec![
            file(
                "AGENTS.md",
                "# Root\n\n| [modules/AGENTS.md](modules/AGENTS.md) | modules |\n",
            ),
            file("CLAUDE.md", "@AGENTS.md\n\n## Notes\n"),
            file(
                "modules/AGENTS.md",
                "These add to [the root's AGENTS.md](../AGENTS.md#rules).\n",
            ),
            file("modules/CLAUDE.md", "@AGENTS.md\n"),
        ]
    }

    fn without(files: Vec<File>, path: &str) -> Vec<File> {
        files.into_iter().filter(|file| file.path != path).collect()
    }

    fn replacing(files: Vec<File>, path: &str, text: &str) -> Vec<File> {
        files
            .into_iter()
            .map(|old| {
                if old.path == path {
                    file(path, text)
                } else {
                    old
                }
            })
            .collect()
    }

    fn one(problems: Vec<String>) -> String {
        assert_eq!(problems.len(), 1, "{problems:#?}");
        problems.into_iter().next().expect("one problem")
    }

    #[test]
    fn files_that_are_paired_and_linked_are_sound() {
        assert_eq!(problems(&sound()), Vec::<String>::new());
        assert_eq!(problems(&[]), Vec::<String>::new());
    }

    #[test]
    fn every_agents_md_has_a_claude_md_that_imports_it() {
        let missing = one(problems(&without(sound(), "modules/CLAUDE.md")));
        assert!(
            missing.starts_with("modules/AGENTS.md has no CLAUDE.md beside it")
                && missing.contains("Add modules/CLAUDE.md holding the line `@AGENTS.md`"),
            "{missing}"
        );

        let quoted = replacing(sound(), "modules/CLAUDE.md", "See `@AGENTS.md`.\n");
        let quoted = one(problems(&quoted));
        assert!(
            quoted.starts_with("modules/CLAUDE.md does not import the AGENTS.md beside it"),
            "{quoted}"
        );
    }

    #[test]
    fn a_claude_md_holds_no_instructions_of_its_own() {
        let mut files = sound();
        files.push(file("server/CLAUDE.md", "Always run the tests.\n"));
        let alone = one(problems(&files));
        assert!(
            alone.starts_with("server/CLAUDE.md has no AGENTS.md beside it")
                && alone.contains("move the text to server/AGENTS.md"),
            "{alone}"
        );
    }

    #[test]
    fn the_root_and_each_folder_link_to_each_other() {
        let unlisted = replacing(sound(), "AGENTS.md", "# Root\n");
        let unlisted = one(problems(&unlisted));
        assert!(
            unlisted.starts_with("The root's AGENTS.md does not link to modules/AGENTS.md"),
            "{unlisted}"
        );

        let alone = replacing(sound(), "modules/AGENTS.md", "Folder rules.\n");
        let alone = one(problems(&alone));
        assert!(
            alone.starts_with("modules/AGENTS.md does not link to the root's AGENTS.md")
                && alone.contains("[the root's AGENTS.md](../AGENTS.md)"),
            "{alone}"
        );

        let mut deep = sound();
        deep.push(file(
            "modules/users/AGENTS.md",
            "These add to [modules/AGENTS.md](../AGENTS.md).\n",
        ));
        deep.push(file("modules/users/CLAUDE.md", "@AGENTS.md\n"));
        let found = problems(&deep);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].contains("does not link to modules/users/AGENTS.md"));
        assert!(found[1].contains("[the root's AGENTS.md](../../AGENTS.md)"));
    }

    #[test]
    fn the_root_links_to_no_file_that_is_gone() {
        let gone = without(without(sound(), "modules/AGENTS.md"), "modules/CLAUDE.md");
        let gone = one(problems(&gone));
        assert!(
            gone.starts_with(
                "The root's AGENTS.md links to modules/AGENTS.md, which does not exist"
            ),
            "{gone}"
        );
    }

    #[test]
    fn the_files_on_the_way_to_a_folder_fit_in_the_budget() {
        let filler = "x".repeat(BUDGET / 2);
        let folder_text = format!("These add to [the root's AGENTS.md](../AGENTS.md).\n{filler}");
        let near = replacing(sound(), "modules/AGENTS.md", &folder_text);
        assert_eq!(problems(&near), Vec::<String>::new());

        let root_text = format!(
            "[modules/AGENTS.md](modules/AGENTS.md)\n[docs/AGENTS.md](docs/AGENTS.md)\n{filler}"
        );
        let mut over = replacing(near, "AGENTS.md", &root_text);
        over.push(file(
            "docs/AGENTS.md",
            "These add to [the root's AGENTS.md](../AGENTS.md).\n",
        ));
        over.push(file("docs/CLAUDE.md", "@AGENTS.md\n"));
        let over = one(problems(&over));
        let sizes = format!(
            "(AGENTS.md {}, modules/AGENTS.md {})",
            root_text.len(),
            folder_text.len()
        );
        assert!(
            over.starts_with("The AGENTS.md files from the root down to modules/AGENTS.md hold")
                && over.contains(&sizes),
            "only the files on the way count, not docs/AGENTS.md: {over}"
        );
    }

    #[test]
    fn collecting_skips_build_output_and_other_checkouts() {
        let root = std::env::temp_dir().join(format!("xtask-agents-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().expect("a folder")).expect("create the folder");
            fs::write(path, text).expect("write the file");
        };
        write("AGENTS.md", "root");
        write(".github/AGENTS.md", "workflows");
        write("target/debug/AGENTS.md", "build output");
        write(".claude/worktrees/other/.git", "gitdir: elsewhere");
        write(".claude/worktrees/other/AGENTS.md", "another checkout");
        write("modules/notes.md", "not an instruction file");

        let mut files = Vec::new();
        let collected = collect(&root, Path::new(""), &mut files);
        fs::remove_dir_all(&root).expect("remove the fixture");
        collected.expect("collect");

        let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, [".github/AGENTS.md", "AGENTS.md"]);
    }
}
