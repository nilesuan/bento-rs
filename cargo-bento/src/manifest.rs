//! What a project takes from the root manifest of Bento's repository: the
//! entries of outside crates, as they are written there with their comments,
//! and where each of Bento's own packages is.

use std::{collections::BTreeMap, ops::Range, path::PathBuf};

use toml_edit::{Document, Item, Table, TableLike};

/// The table at `path` below `table`, however it is written.
pub fn at<'a>(table: &'a dyn TableLike, path: &[&str]) -> Option<&'a dyn TableLike> {
    path.iter()
        .try_fold(table, |table, key| table.get(key)?.as_table_like())
}

/// A `Cargo.toml`, read.
#[derive(Debug)]
pub struct Manifest {
    text: String,
    document: Document<String>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let document = Document::parse(text.to_owned()).map_err(|err| err.to_string())?;
        Ok(Self {
            text: text.to_owned(),
            document,
        })
    }

    /// The table at `path`, such as `workspace.package`.
    pub fn table(&self, path: &str) -> Option<&Table> {
        path.split('.')
            .try_fold(self.document.as_table(), |table, key| {
                table.get(key)?.as_table()
            })
    }

    /// The value of `key` in `[workspace.package]`.
    pub fn package_value(&self, key: &str) -> Option<&str> {
        self.table("workspace.package")?.get(key)?.as_str()
    }

    /// Bento's own packages, by name, with the folder of each: the entries of
    /// `[workspace.dependencies]` that name both.
    pub fn packages(&self) -> BTreeMap<String, PathBuf> {
        let dependencies = self.table("workspace.dependencies");
        dependencies
            .into_iter()
            .flat_map(Table::iter)
            .filter_map(|(_, entry)| {
                let value = |key| entry.get(key).and_then(Item::as_str);
                Some((value("package")?.to_owned(), value("path")?.into()))
            })
            .collect()
    }

    /// The entry of `name` in `[workspace.dependencies]`, with the comment
    /// above it.
    pub fn dependency(&self, name: &str) -> Option<&str> {
        let (key, entry) = self.table("workspace.dependencies")?.get_key_value(name)?;
        self.lines_of(key.span()?.start..entry.span()?.end)
    }

    /// Each table whose header starts with `start`, such as `workspace.lints`,
    /// with the comment above it, and an empty line between two.
    pub fn tables(&self, start: &str) -> Option<String> {
        let text = &self.text;
        let headers: Vec<usize> = text
            .match_indices('[')
            .map(|(at, _)| at)
            .filter(|&at| at == 0 || text[..at].ends_with('\n'))
            .collect();
        let tables: Vec<&str> = headers
            .iter()
            .enumerate()
            .filter(|&(_, &at)| {
                text[at + 1..]
                    .strip_prefix(start)
                    .is_some_and(|rest| rest.starts_with(['.', ']']))
            })
            .filter_map(|(nth, &at)| {
                let end = headers
                    .get(nth + 1)
                    .map_or(text.len(), |&next| self.with_comment(next..next).start);
                self.lines_of(at..end)
            })
            .map(str::trim_end)
            .collect();
        (!tables.is_empty()).then(|| tables.join("\n\n"))
    }

    /// The whole lines that `range` is on, and the comment above them.
    fn lines_of(&self, range: Range<usize>) -> Option<&str> {
        let range = self.with_comment(range);
        let end = self.text[range.end..]
            .find('\n')
            .filter(|_| !self.text[..range.end].ends_with('\n'))
            .map_or(range.end, |more| range.end + more);
        self.text.get(range.start..end)
    }

    /// `range`, from the start of its first line, or of the comment that ends
    /// just above it.
    fn with_comment(&self, range: Range<usize>) -> Range<usize> {
        let line = |end: usize| self.text[..end].rfind('\n').map_or(0, |at| at + 1);
        let mut start = line(range.start);
        while start > 0 {
            let above = line(start - 1);
            if !self.text[above..].starts_with('#') {
                break;
            }
            start = above;
        }
        start..range.end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = r##"[workspace]
members = [
    "shared/kernel",
]

[workspace.package]
version = "1.2.3"

[workspace.dependencies]
# Internal crates.
kernel = { package = "a-kernel", path = "shared/kernel" }
orders-domain = { path = "modules/orders/domain" }

# External crates.
anyhow = "1.0.105"
# Two lines,
# above it.
axum = { version = "0.8.9", features = [
    "macros",
    # `#` in a comment, [and brackets].
    "json",
] } # and one beside it
uuid = "1.29.3"

[workspace.metadata.prove]
rust = "1.0"

[workspace.lints.rust]
unsafe_code = "forbid"

# Why the next one is as it is,
# [in two lines].
[workspace.lints.clippy]
all = { level = "warn", priority = -1 }

# This is of the profile.
[profile.dev.package."*"]
debug = "line-tables-only"
"##;

    fn root() -> Manifest {
        Manifest::parse(ROOT).expect("a manifest")
    }

    #[test]
    fn a_dependency_comes_with_its_comment_and_all_its_lines() {
        let root = root();
        assert_eq!(root.dependency("uuid"), Some("uuid = \"1.29.3\""));
        assert_eq!(
            root.dependency("axum"),
            Some(
                "# Two lines,\n# above it.\naxum = { version = \"0.8.9\", features = [\n    \
                 \"macros\",\n    # `#` in a comment, [and brackets].\n    \"json\",\n] } # and \
                 one beside it"
            )
        );
        assert_eq!(root.dependency("tokio"), None);
    }

    #[test]
    fn a_table_comes_with_its_comment_and_not_the_next_ones() {
        let root = root();
        assert_eq!(
            root.tables("workspace.lints").as_deref(),
            Some(
                "[workspace.lints.rust]\nunsafe_code = \"forbid\"\n\n# Why the next one is as it \
                 is,\n# [in two lines].\n[workspace.lints.clippy]\nall = { level = \"warn\", \
                 priority = -1 }"
            )
        );
        assert_eq!(
            root.tables("profile").as_deref(),
            Some(
                "# This is of the profile.\n[profile.dev.package.\"*\"]\ndebug = \
                 \"line-tables-only\""
            )
        );
        assert_eq!(root.tables("workspace.lint"), None);
    }

    #[test]
    fn finds_the_folders_of_the_packages_and_the_version() {
        let root = root();
        assert_eq!(
            root.packages(),
            BTreeMap::from([("a-kernel".to_owned(), PathBuf::from("shared/kernel"))])
        );
        assert_eq!(root.package_value("version"), Some("1.2.3"));
        assert_eq!(root.package_value("license"), None);
    }
}
