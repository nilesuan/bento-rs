//! The files of Bento's repository that the checks and the generators send a
//! reader to.
//!
//! A project that takes the checks as a package has few of them. Where it
//! lacks one, what it reads links to the file as it was in the release that
//! the checks are of ([ADR 0200](../../docs/adr/0200-give-a-project-the-checks-as-a-package.md)).

use std::path::Path;

/// Each file that a message, or what a generator writes, names by its path.
/// None is one that a project would be told to write, or that it is missing.
const FILES: &[&str] = &[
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
}
