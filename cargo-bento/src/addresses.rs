//! Where a reader of a project finds a file of Bento's that the project has
//! not got: on GitHub, as the release has it.
//!
//! What a project copies from Bento's repository names files of the
//! repository, in links and in comments, by their paths from its root. The
//! project has some of them, and those paths stay. The others become
//! addresses, so that none leads nowhere.

use std::{collections::BTreeSet, ops::Range};

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// The files of a project and those of the repository, each by its path from
/// the root with `/` between folders.
pub struct Addresses<'a> {
    pub project: &'a BTreeSet<String>,
    pub repository: &'a BTreeSet<String>,
    /// The repository's own address.
    pub url: &'a str,
    /// The tag, commit or branch whose files GitHub shows.
    pub reference: &'a str,
}

/// What a path names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Folder,
}

impl Addresses<'_> {
    /// The Markdown `text` of the project's file at `path`, with the address
    /// of each file that a link names and the project lacks. A path that
    /// stands as code, `like/this.rs`, becomes a link.
    pub fn in_markdown(&self, path: &str, text: &str) -> Result<String, String> {
        self.edited(path, text, true)
    }

    /// The same for the links alone: what stands as code stays, since it
    /// names a file that its reader has.
    pub fn in_links(&self, path: &str, text: &str) -> Result<String, String> {
        self.edited(path, text, false)
    }

    fn edited(&self, path: &str, text: &str, code: bool) -> Result<String, String> {
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        let mut links = 0;
        let mut block = false;
        for (event, range) in Parser::new_ext(text, Options::ENABLE_TABLES).into_offset_iter() {
            match event {
                Event::Start(Tag::Link { dest_url, .. }) => {
                    links += 1;
                    if let Some(address) = self.target(path, &dest_url)? {
                        let link = &text[range.clone()];
                        let at = link.rfind(&format!("({dest_url}")).ok_or_else(|| {
                            format!("{link} is not written as [text](target), which this reads")
                        })?;
                        let start = range.start + at + 1;
                        edits.push((start..start + dest_url.len(), address));
                    }
                }
                Event::End(TagEnd::Link) => links -= 1,
                Event::Code(path_like) if code && links == 0 => {
                    if let Some(address) = self.path_in(path, &path_like) {
                        let code = &text[range.clone()];
                        edits.push((range, format!("[{code}]({address})")));
                    }
                }
                Event::Start(Tag::CodeBlock(_)) => block = code,
                Event::End(TagEnd::CodeBlock) => block = false,
                Event::Text(_) if block => {
                    let words = self.in_words(&text[range.clone()]);
                    edits.push((range, words));
                }
                _ => {}
            }
        }
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        for (range, new) in edits {
            out.push_str(&text[done..range.start]);
            out.push_str(&new);
            done = range.end;
        }
        out.push_str(&text[done..]);
        Ok(out)
    }

    /// `text`, a file that is no Markdown, with the address of each file that
    /// a comment names and the project lacks: a line that starts with a `#`
    /// or a `//`.
    pub fn in_comments(&self, text: &str) -> String {
        text.split_inclusive('\n')
            .map(|line| {
                let start = line.trim_start();
                let attribute = start.starts_with("#[") || start.starts_with("#![");
                if start.starts_with("//") || start.starts_with('#') && !attribute {
                    self.in_words(line)
                } else {
                    line.to_owned()
                }
            })
            .collect()
    }

    /// `text`, with the address of each word that is a path from the root.
    fn in_words(&self, text: &str) -> String {
        let ends = |c: char| c.is_whitespace() || "`\"'()[]<>,;|".contains(c);
        text.split_inclusive(ends)
            .map(|word| {
                let path = word.trim_end_matches(ends).trim_end_matches(['.', ':']);
                match self.path_in("", path) {
                    Some(address) => address + &word[path.len()..],
                    None => word.to_owned(),
                }
            })
            .collect()
    }

    /// The address of the file that `path` names, from the root, or from the
    /// folder of the project's file `from`, if the project lacks it. A word
    /// alone, such as `server`, names a file at the root or nothing.
    fn path_in(&self, from: &str, path: &str) -> Option<String> {
        let (path, anchor) = path.split_once('#').unwrap_or((path, ""));
        let path = path.trim_end_matches('/');
        let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
        let from_the_root = resolve("", path)?;
        for path in [from_the_root, resolve(folder, path)?] {
            if kind(self.project, &path).is_some() {
                return None;
            }
            match kind(self.repository, &path) {
                Some(Kind::Folder) if !path.contains('/') => {}
                Some(kind) => return Some(self.address(&path, kind, anchor)),
                None => {}
            }
        }
        None
    }

    /// The address of the repository's file or folder at `path`, which the
    /// project may have too. None if the repository has it not.
    pub fn of(&self, path: &str) -> Option<String> {
        Some(self.address(path, kind(self.repository, path)?, ""))
    }

    /// The address of all the repository's files.
    pub fn of_the_root(&self) -> String {
        format!("{}/tree/{}", self.url, self.reference)
    }

    /// The address of what a link in the project's file `from` leads to, if
    /// the project lacks it. None too for a link that is an address already,
    /// or a placeholder of one.
    fn target(&self, from: &str, target: &str) -> Result<Option<String>, String> {
        let elsewhere = target.contains("://") || target.starts_with("mailto:");
        if elsewhere || target.starts_with(['#', '{']) {
            return Ok(None);
        }
        let (path, anchor) = target.split_once('#').unwrap_or((target, ""));
        let folder = from.rsplit_once('/').map_or("", |(folder, _)| folder);
        let nowhere = || {
            format!("the link to {target} leads to no file of the project's or of the repository's")
        };
        let path = resolve(folder, path.trim_end_matches('/')).ok_or_else(nowhere)?;
        if kind(self.project, &path).is_some() {
            return Ok(None);
        }
        let kind = kind(self.repository, &path).ok_or_else(nowhere)?;
        Ok(Some(self.address(&path, kind, anchor)))
    }

    fn address(&self, path: &str, kind: Kind, anchor: &str) -> String {
        let shown = match kind {
            Kind::File => "blob",
            Kind::Folder => "tree",
        };
        let hash = if anchor.is_empty() { "" } else { "#" };
        format!(
            "{}/{shown}/{}/{path}{hash}{anchor}",
            self.url, self.reference
        )
    }
}

/// What `path` is of the files `paths`.
fn kind(paths: &BTreeSet<String>, path: &str) -> Option<Kind> {
    if paths.contains(path) {
        return Some(Kind::File);
    }
    let start = format!("{path}/");
    let first = paths.range(start.clone()..).next()?;
    first.starts_with(&start).then_some(Kind::Folder)
}

/// `path`, read from `folder`, as a path from the root. None if it leaves the
/// root, or names it.
fn resolve(folder: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(|&path| path.to_owned()).collect()
    }

    /// Reads `text` with `read`, for a project that has a few of the files.
    fn with<T>(read: impl Fn(&Addresses) -> T) -> T {
        let shared = [
            "AGENTS.md",
            "Dockerfile",
            "modules/AGENTS.md",
            "server/src/lib.rs",
        ];
        let project = paths(&shared);
        let mut repository = paths(&[
            "CHANGELOG.md",
            "docs/adr/0014-bridges.md",
            "docs/architecture.md",
            "modules/orders/domain/src/lib.rs",
            "server/tests/api/refusals.rs",
        ]);
        repository.extend(project.iter().cloned());
        read(&Addresses {
            project: &project,
            repository: &repository,
            url: "https://git.example/it",
            reference: "v1.2.3",
        })
    }

    fn markdown(path: &str, text: &str) -> String {
        with(|addresses| addresses.in_markdown(path, text)).expect("every link leads somewhere")
    }

    fn comments(text: &str) -> String {
        with(|addresses| addresses.in_comments(text))
    }

    #[test]
    fn a_link_to_what_the_project_lacks_leads_to_the_release() {
        assert_eq!(
            markdown(
                "modules/AGENTS.md",
                "| See [the `rules`](../docs/architecture.md#rules), [this](../AGENTS.md#here) \
                 and [orders](orders/). |\n"
            ),
            "| See [the `rules`](https://git.example/it/blob/v1.2.3/docs/architecture.md#rules), \
             [this](../AGENTS.md#here) and \
             [orders](https://git.example/it/tree/v1.2.3/modules/orders). |\n"
        );
        for untouched in [
            "[a](https://example.com/docs/architecture.md) [b](#rules) [c](mailto:a@b.example)\n",
            "[`docs/architecture.md`](https://example.com)\n",
            "[a]({{address}}) [b]({{address CHANGELOG.md}}#rules)\n",
        ] {
            assert_eq!(markdown("AGENTS.md", untouched), untouched);
        }
    }

    #[test]
    fn a_file_that_the_project_has_too_has_an_address() {
        with(|addresses| {
            let of = |path| addresses.of(path);
            assert_eq!(
                of("AGENTS.md").as_deref(),
                Some("https://git.example/it/blob/v1.2.3/AGENTS.md")
            );
            assert_eq!(
                of("modules/orders").as_deref(),
                Some("https://git.example/it/tree/v1.2.3/modules/orders")
            );
            assert_eq!(of("docs/gone.md"), None);
            assert_eq!(
                addresses.of_the_root(),
                "https://git.example/it/tree/v1.2.3"
            );
        });
    }

    #[test]
    fn refuses_a_link_that_leads_nowhere() {
        for link in ["[a](docs/gone.md)", "[a](../../up.md)"] {
            let refused = with(|addresses| addresses.in_markdown("modules/AGENTS.md", link));
            assert!(
                refused.as_ref().is_err_and(|err| err.contains("no file")),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn links_alone_may_become_addresses() {
        let text = "See [it](../docs/architecture.md#rules), in `docs/architecture.md`.\n\n\
                    ```sh\ncat docs/architecture.md\n```\n";
        let read = with(|addresses| addresses.in_links("modules/AGENTS.md", text));
        let address = "https://git.example/it/blob/v1.2.3/docs/architecture.md#rules";
        assert_eq!(
            read,
            Ok(text.replace("../docs/architecture.md#rules", address))
        );
    }

    #[test]
    fn a_path_that_stands_as_code_becomes_a_link() {
        assert_eq!(
            markdown(
                "server/AGENTS.md",
                "As [the rules](../AGENTS.md) say, in `tests/api/refusals.rs` and \
                 `docs/architecture.md`, not `src/lib.rs`, `server`, `modules/orders/api` or \
                 `CHANGELOG.md`'s.\n"
            ),
            "As [the rules](../AGENTS.md) say, in [`tests/api/refusals.rs`]\
             (https://git.example/it/blob/v1.2.3/server/tests/api/refusals.rs) and \
             [`docs/architecture.md`](https://git.example/it/blob/v1.2.3/docs/architecture.md), \
             not `src/lib.rs`, `server`, `modules/orders/api` or \
             [`CHANGELOG.md`](https://git.example/it/blob/v1.2.3/CHANGELOG.md)'s.\n"
        );
    }

    #[test]
    fn a_block_of_code_has_addresses_and_no_links() {
        assert_eq!(
            markdown(
                "server/AGENTS.md",
                "```text\nsrc/lib.rs  as docs/architecture.md says\n```\n"
            ),
            "```text\nsrc/lib.rs  as https://git.example/it/blob/v1.2.3/docs/architecture.md \
             says\n```\n"
        );
    }

    #[test]
    fn a_comment_has_the_address_and_code_stays_as_it_is() {
        assert_eq!(
            comments(
                "# As docs/architecture.md#data says (docs/adr/0014-bridges.md).\n\
                 COPY docs/architecture.md .\n    \
                 // See `Dockerfile`, modules/orders/domain and https://a.example/CHANGELOG.md:\n\
                 #[doc = \"docs/architecture.md\"]\n"
            ),
            "# As https://git.example/it/blob/v1.2.3/docs/architecture.md#data says \
             (https://git.example/it/blob/v1.2.3/docs/adr/0014-bridges.md).\n\
             COPY docs/architecture.md .\n    \
             // See `Dockerfile`, https://git.example/it/tree/v1.2.3/modules/orders/domain and \
             https://a.example/CHANGELOG.md:\n\
             #[doc = \"docs/architecture.md\"]\n"
        );
    }

    #[test]
    fn a_word_alone_is_a_folder_only_with_a_path() {
        assert_eq!(
            comments("# docs and server/tests/\n")
                .matches("https")
                .count(),
            1
        );
    }
}
