//! The files of Bento's repository that the checks and the generators send a
//! reader to.
//!
//! A project that takes the checks as a package has few of them. Where it
//! lacks one, what it reads links to the file as it was in the release that
//! the checks are of ([ADR 0200](../../docs/adr/0200-give-a-project-the-checks-as-a-package.md)).
//!
//! What the framework and its modules say gives such a link at all times,
//! with `kernel::document!`. A test here checks that each names a file that
//! is there, and a heading in it ([ADR 0236](../../docs/adr/0236-give-the-address-of-a-document-that-a-message-names.md)):
//! a change to the documents alone runs the tests of this package, and none
//! of theirs.

use std::path::Path;

/// Each file that a message, or what a generator writes, names by its path.
/// None is one that a project would be told to write, or that it is missing.
const FILES: &[&str] = &[
    "docs/adr/0037-what-the-api-promises-its-clients.md",
    "docs/architecture.md",
    "docs/guides/add-a-module.md",
    "docs/guides/add-a-use-case.md",
    "docs/guides/change-the-database-schema.md",
    "docs/guides/prove-a-function.md",
    "docs/product/build-and-deployment.md",
    "docs/testing.md",
    "framework/AGENTS.md",
    "framework/UPGRADE.md",
    "framework/src/bridges/",
    "framework/src/modules.rs",
    "framework/tests/hooks/app.rs",
    "framework/tests/hooks/library.rs",
    "server/src/orders.rs",
    "xtask/src/architecture.rs",
    "xtask/src/fuzzing.rs",
    "xtask/src/integrations.rs",
    "xtask/src/prove.rs",
];

/// Where to read the files of the release that these checks are of.
const RELEASE: &str = concat!(
    env!("CARGO_PKG_REPOSITORY"),
    "/blob/v",
    env!("CARGO_PKG_VERSION"),
    "/"
);

/// Where to read `file` as that release has it, whether or not the project has
/// one of the name.
pub(crate) fn released(file: &str) -> String {
    format!("{RELEASE}{file}")
}

/// `text`, with a link in place of the path of each file of [`FILES`] that the
/// workspace at `root` does not have.
pub(crate) fn linked(root: &Path, text: &str) -> String {
    let mut text = text.to_owned();
    for file in FILES {
        if !text.contains(file) || root.join(file).exists() {
            continue;
        }
        let mut parts = text.split(file);
        let mut out = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            // The end of a longer path, or of a link that is there already.
            if !out.ends_with(|c: char| c == '/' || c.is_alphanumeric()) {
                out.push_str(RELEASE);
            }
            out.push_str(file);
            out.push_str(part);
        }
        text = out;
    }
    text
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::{Fixture, workspace_root};

    #[test]
    fn a_file_that_the_workspace_lacks_is_linked_as_the_release_had_it() {
        let project = Fixture::new();
        project.write("docs/architecture.md", "# Ours\n");
        let said = "The rules are in docs/architecture.md, how to add a module in \
                    docs/guides/add-a-module.md (docs/guides/add-a-module.md).";
        let link = format!("{RELEASE}docs/guides/add-a-module.md");

        let read = linked(&project.0, said);

        assert_eq!(
            read,
            format!(
                "The rules are in docs/architecture.md, how to add a module in {link} ({link})."
            )
        );
        assert_eq!(linked(&project.0, &read), read, "a link stays as it is");
        let longer = "modules/billing/docs/architecture.md";
        assert_eq!(linked(&Fixture::new().0, longer), longer);
        assert!(
            RELEASE.starts_with("https://") && RELEASE.ends_with("/"),
            "{RELEASE}"
        );
    }

    /// What these files say to a person, and so not their comments or tests.
    fn said() -> Vec<(String, String)> {
        let root = workspace_root();
        crate::links::files(&root, &mut Vec::new())
            .into_iter()
            .filter(|file| {
                file.starts_with("xtask/templates/")
                    || file.starts_with("xtask/src/")
                        && file.ends_with(".rs")
                        && !file.contains("/tests")
                        && !file.ends_with("/documents.rs")
            })
            .map(|file| {
                let text = std::fs::read_to_string(root.join(&file)).expect("a file");
                let text = text.split("#[cfg(test)]\nmod tests").next().unwrap_or("");
                let comments = file.starts_with("xtask/src/");
                let lines = text
                    .lines()
                    .filter(|line| !comments || !line.trim_start().starts_with("//"));
                (file, lines.collect::<Vec<_>>().join("\n"))
            })
            .collect()
    }

    /// The path at the start of `text`, as a sentence may end with it.
    fn path(text: &str) -> &str {
        let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || "/._-".contains(c)));
        text[..end.unwrap_or(text.len())].trim_end_matches('.')
    }

    /// One that the list lacks would send the reader of a project to a file
    /// that is not there, and one that has moved would send everyone there.
    #[test]
    fn the_list_holds_each_file_that_a_message_names_and_each_is_there() {
        let root = workspace_root();
        for file in FILES {
            // A project made from a clone of this repository may have taken
            // the example out, and is sent to the release's.
            let taken_out = file.ends_with("/orders.rs") && !root.join("modules/orders").exists();
            assert!(taken_out || root.join(file).exists(), "{file} is not there");
        }

        let mut named = BTreeSet::new();
        for (file, text) in said() {
            for start in ["docs/", "framework/", "server/src/orders", "xtask/src/"] {
                for (at, _) in text.match_indices(start) {
                    let (before, path) = (&text[..at], path(&text[at..]));
                    let part = before.ends_with(|c: char| c == '/' || c.is_alphanumeric());
                    // A string that is a path is there to compare with one.
                    let compared =
                        before.ends_with(['"', '!']) && text[at + path.len()..].starts_with('"');
                    // A folder at the root is a place, and no file to read.
                    if !part && !compared && path != start {
                        named.insert((path.to_owned(), file.clone()));
                    }
                }
            }
        }
        let missing: Vec<_> = named
            .iter()
            .filter(|(path, _)| !FILES.contains(&path.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "list these in FILES, in xtask/src/documents.rs: {missing:#?}"
        );
        for file in FILES {
            assert!(
                named.iter().any(|(path, _)| path == file),
                "nothing names {file}: take it off the list"
            );
        }
    }

    /// What the kernel's macro `document!` is given in a file of Rust, each
    /// with its line. It takes a literal alone.
    fn given(text: &str) -> Vec<(usize, String)> {
        text.match_indices("document!(")
            .map(|(at, call)| {
                let line = text[..at].matches('\n').count() + 1;
                let path = text[at + call.len()..].trim_start().strip_prefix('"');
                let path = path.and_then(|path| path.split_once('"'));
                (line, path.expect("a path in quotes").0.to_owned())
            })
            .collect()
    }

    /// The files of code whose messages give addresses, each with what they
    /// give.
    fn giving() -> Vec<(String, Vec<(usize, String)>)> {
        let split = "concat!(\"See \", kernel::document!(\n    \"docs/a.md#b\"\n));";
        assert_eq!(given(split), [(1, "docs/a.md#b".to_owned())]);

        let root = workspace_root();
        let giving: Vec<_> = crate::links::files(&root, &mut Vec::new())
            .into_iter()
            .filter(|file| {
                let says = ["framework/", "modules/", "server/", "shared/", "testing/"];
                file.ends_with(".rs") && says.iter().any(|folder| file.starts_with(folder))
            })
            .map(|file| {
                let text = std::fs::read_to_string(root.join(&file)).expect("a file");
                (file, given(&text))
            })
            .filter(|(_, given)| !given.is_empty())
            .collect();
        assert!(giving.len() > 5, "{giving:?}");
        giving
    }

    /// A document that moves, or a heading that is written anew, takes the
    /// messages that name it along.
    #[test]
    fn each_address_in_a_message_leads_to_a_heading_that_is_there() {
        // As one page of links, a line for each, which the check of the
        // documents' own reads.
        let page = "messages.md";
        let mut places = Vec::new();
        let mut links = String::new();
        for (file, given) in giving() {
            for (line, path) in given {
                places.push(format!("{file}:{line}"));
                links += &format!("- [it](/{path})\n");
            }
        }
        let root = workspace_root();
        let mut files = crate::links::files(&root, &mut Vec::new());
        files.insert(page.to_owned());
        let problems = crate::links::problems(&files, page, &|file| {
            Ok(if file == page {
                links.clone()
            } else {
                std::fs::read_to_string(root.join(file)).expect("a document")
            })
        });
        let problems: Vec<_> = problems
            .iter()
            .map(|problem| {
                let line = problem.strip_prefix("messages.md:").expect("the page");
                let (line, what) = line.split_once(": ").expect("the line first");
                let line: usize = line.parse().expect("a line");
                format!("{}: {what}", places[line - 1])
            })
            .collect();
        assert!(problems.is_empty(), "{problems:#?}");
    }

    /// The macro makes the address of these two, and Cargo gives it an empty
    /// one where a manifest has none.
    #[test]
    fn each_package_that_gives_an_address_has_a_repository_and_a_version() {
        let root = workspace_root();
        for (file, _) in giving() {
            // The package's own manifest is the nearest one.
            let manifest = Path::new(&file)
                .ancestors()
                .find_map(|folder| {
                    std::fs::read_to_string(root.join(folder).join("Cargo.toml")).ok()
                })
                .expect("the workspace's, at least");
            for field in ["repository", "version"] {
                assert!(
                    manifest.contains(&format!("\n{field}.workspace = true\n")),
                    "{file} gives an address, which is made of its package's `{field}`: write \
                     `{field}.workspace = true` in the package's Cargo.toml"
                );
            }
        }
    }
}
