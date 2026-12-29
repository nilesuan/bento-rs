//! The links of the Markdown files resolve, anchors included, as
//! [docs/AGENTS.md](../../docs/AGENTS.md) asks
//! ([ADR 0089](../../docs/adr/0089-check-that-markdown-links-resolve.md)).
//!
//! The check reads each Markdown file of the repository, `*.md`: each that
//! git tracks, and each new one that it does not ignore. `pulldown-cmark`
//! reads the Markdown in it, with GitHub's additions, so what GitHub shows
//! as code or as text, or hides in a comment, is no link here either. The
//! check takes each link, `[text](target)`, `[label]: target` or
//! `<a href="target">`, and checks its target:
//!
//! - **Its path names a file or a folder of the repository**, from the
//!   folder of the file that holds the link, or from the root when it
//!   starts with `/`, as GitHub reads it.
//! - **Its anchor is one that the Markdown file has**: in
//!   `architecture.md#security`, one of `architecture.md`'s, and in
//!   `#security` alone, one of the file that holds the link. GitHub makes a
//!   heading's anchor from its text: in lower case, without punctuation but
//!   `-` and `_`, and with each space a `-`. A heading whose anchor an
//!   earlier one has takes `-1`, then `-2`, and so on. An `<a id>` or an
//!   `<a name>` makes one too.
//!
//! It skips images; a target elsewhere, which only the network could check,
//! `https://…`, `//…` or `mailto:…`; and an anchor on a file that is not
//! Markdown, such as a line's, `#L10`.
//!
//! It leaves the links of the files that `cargo bento new` writes into a new
//! project, in `cargo-bento/template/`: they start at that project's root,
//! and its own checks check them there.
//!
//! Where git cannot list the files, as in a copy of the tree without its
//! `.git`, the check reads every file of the working tree but what git and
//! the build write, what people upload, and other checkouts.

use std::{
    collections::{BTreeSet, HashMap},
    fs, mem,
    path::{Component, Path},
};

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};
use unicode_properties::{GeneralCategory, UnicodeGeneralCategory};

use crate::{
    affected::one_line,
    agents::{NEW_PROJECT, skipped},
};

/// What GitHub adds to CommonMark that changes which links and headings a
/// file has. Not its formulas, `$…$`: a link in one is checked.
const GITHUB: Options = Options::ENABLE_TABLES.union(Options::ENABLE_FOOTNOTES);

/// Checks the links of the Markdown files under `root`, against the files
/// of its repository, which may hold it in a folder. Returns one message
/// per problem; each names the file, from the repository's root, the line
/// and the link, and says how to fix it. A file that it cannot read is one
/// more problem, and the others are still reported.
pub fn check(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    // The workspace may be in a folder of its repository, as `cargo xtask
    // affected` allows. GitHub reads a link from the repository's root, so
    // the check names its files from there, and checks the links of the
    // workspace's own Markdown files.
    let (top, prefix) = match (
        crate::affected::git(root, &["rev-parse", "--show-cdup"]),
        crate::affected::git(root, &["rev-parse", "--show-prefix"]),
    ) {
        (Ok(up), Ok(prefix)) => (root.join(up.trim_end()), prefix.trim_end().to_owned()),
        _ => (root.to_path_buf(), String::new()),
    };
    let files = files(&top, &mut found);
    found.extend(problems(&files, &prefix, &|path| {
        let full = top.join(path);
        fs::read_to_string(&full).map_err(|err| could_not_read(&full, &err))
    }));
    found
}

/// The repository's files, from the root, with `/` between folders: each
/// that git tracks, and each new one that it does not ignore, that the
/// working tree holds. Where git cannot list them, every file of the
/// working tree but those in folders that are [`skipped`] and in other
/// checkouts.
pub fn files(root: &Path, unreadable: &mut Vec<String>) -> BTreeSet<String> {
    let listed = crate::affected::git(
        root,
        &[
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    );
    match listed {
        Ok(listed) => listed
            .split('\0')
            // git lists a checkout of its own inside this one, which it
            // does not track, as a folder, ending in `/`.
            .map(|path| path.trim_end_matches('/'))
            .filter(|path| !path.is_empty())
            // A file that git tracks, but that is gone from the working tree.
            .filter(|path| fs::symlink_metadata(root.join(path)).is_ok())
            .map(str::to_owned)
            .collect(),
        Err(_) => {
            let mut files = BTreeSet::new();
            walk(root, Path::new(""), &mut files, unreadable);
            files
        }
    }
}

/// Adds the files in `dir`, from `root`, and in the folders below it, to
/// `files`, and what it could not read to `unreadable`. It passes over the
/// folders that are [`skipped`], and one with a `.git` of its own, which is
/// another checkout. A link counts as a file, and is not followed.
fn walk(root: &Path, dir: &Path, files: &mut BTreeSet<String>, unreadable: &mut Vec<String>) {
    let full = root.join(dir);
    let entries = fs::read_dir(&full).and_then(|entries| entries.collect::<Result<Vec<_>, _>>());
    let entries = match entries {
        Ok(entries) => entries,
        Err(err) => return unreadable.push(could_not_read(&full, &err)),
    };
    for entry in entries {
        let relative = dir.join(entry.file_name());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {
                if !skipped(&relative) && !entry.path().join(".git").exists() {
                    walk(root, &relative, files, unreadable);
                }
            }
            Ok(_) => {
                files.insert(slashed(&relative));
            }
            Err(err) => unreadable.push(could_not_read(&entry.path(), &err)),
        }
    }
}

fn could_not_read(path: &Path, err: &std::io::Error) -> String {
    one_line(&format!(
        "Could not read {}: {err}. Make it readable, or remove it.",
        path.display()
    ))
}

/// What is wrong with the links of the Markdown files under `folder`, `""`
/// for all, of a repository whose files are `files`, by their paths from
/// the root. `read` gives a file's text, or says why it cannot.
pub fn problems(
    files: &BTreeSet<String>,
    folder: &str,
    read: &dyn Fn(&str) -> Result<String, String>,
) -> Vec<String> {
    let mut folders = BTreeSet::from([String::new()]);
    for file in files {
        let mut path = file.as_str();
        while let Some((folder, _)) = path.rsplit_once('/') {
            folders.insert(folder.to_owned());
            path = folder;
        }
    }
    let mut repository = Repository {
        files,
        folders,
        read,
        pages: HashMap::new(),
        unreadable: Vec::new(),
    };
    let new_project = format!("{folder}{NEW_PROJECT}/");
    let mut found = Vec::new();
    for file in files.iter().filter(|file| {
        file.starts_with(folder) && !file.starts_with(&new_project) && is_markdown(file)
    }) {
        let links = match repository.page(file) {
            Some(page) => mem::take(&mut page.links),
            None => continue,
        };
        for link in links {
            if let Some(problem) = repository.problem(file, &link.target) {
                found.push(one_line(&format!("{file}:{}: {problem}", link.line)));
            }
        }
    }
    found.extend(repository.unreadable);
    found
}

/// What a link can name: the repository's files and folders, and what its
/// Markdown files hold.
struct Repository<'a> {
    files: &'a BTreeSet<String>,
    /// Each folder that holds a file, the root, `""`, included.
    folders: BTreeSet<String>,
    read: &'a dyn Fn(&str) -> Result<String, String>,
    /// The Markdown files read so far, `None` for one that cannot be read.
    pages: HashMap<String, Option<Page>>,
    /// Why each of those cannot be read.
    unreadable: Vec<String>,
}

impl Repository<'_> {
    /// What the Markdown file at `path` holds. A file is read when it is
    /// first asked for: in a repository that holds the workspace in a
    /// folder, one outside it only once a link names one of its anchors.
    fn page(&mut self, path: &str) -> Option<&mut Page> {
        if !self.pages.contains_key(path) {
            let page = match (self.read)(path) {
                Ok(text) => Some(Page::read(&text)),
                Err(problem) => {
                    self.unreadable.push(problem);
                    None
                }
            };
            self.pages.insert(path.to_owned(), page);
        }
        self.pages.get_mut(path)?.as_mut()
    }

    /// What is wrong with the link to `target` that the file at `from`
    /// holds, if anything.
    fn problem(&mut self, from: &str, target: &str) -> Option<String> {
        if target.is_empty() || is_elsewhere(target) {
            return None;
        }
        let (path, anchor) = match target.split_once('#') {
            Some((path, anchor)) => (path, Some(anchor)),
            None => (target, None),
        };
        // A query asks for another view of the file, such as its source,
        // `?plain=1`, whose anchors are its lines.
        let (path, query) = match path.split_once('?') {
            Some((path, _)) => (path, true),
            None => (path, false),
        };
        let path = decoded(path);
        let folder = folder(from);
        let start = if folder.is_empty() {
            format!("from the root, where {from} is")
        } else {
            format!("from {folder}/, where {from} is, or from the root when it starts with `/`")
        };
        let named = if path.is_empty() {
            Some(from.to_owned())
        } else {
            resolved(folder, &path)
        };
        let Some(named) = named else {
            return Some(format!(
                "`{target}` climbs above the repository's root, where none of its files are. \
                 Its path starts {start}: link to a file of the repository from there, or to \
                 a page elsewhere by its full address, https://…."
            ));
        };
        if !self.files.contains(&named) && !self.folders.contains(&named) {
            let fix = match self.line_of(&named, &path) {
                Some(link) => format!("Name a line of a file in the anchor, as {link} does."),
                None => format!(
                    "Its path starts {start}: point it at the file or the folder where it is \
                     now, or remove the link."
                ),
            };
            return Some(format!(
                "`{target}` names {named}, which is not in the repository, so the link leads \
                 nowhere. {fix}"
            ));
        }
        let anchor = decoded(anchor?);
        if anchor.is_empty() || query || !is_markdown(&named) || !self.files.contains(&named) {
            return None;
        }
        // A file that could not be read is a problem of its own.
        let known = &self.page(&named)?.anchors;
        if known.contains(&anchor) {
            return None;
        }
        let fix = match nearest(&anchor, known) {
            Some(near) => {
                format!("Link to one that it has, such as #{near}, or remove the anchor.")
            }
            None => "It has none: remove the anchor.".to_owned(),
        };
        Some(format!(
            "`{target}` names the anchor #{anchor}, which {named} does not have, so the link \
             opens the file at its top. GitHub makes a heading's anchor of its text: in lower \
             case, without punctuation but `-` and `_`, with each space a `-`, and `-1`, `-2` \
             after a repeated heading. An `<a id>` or an `<a name>` makes one too. {fix}"
        ))
    }

    /// The link to a line of a file that `path`, which names `named` from
    /// the root, was meant to be, if it ends as an editor names a line,
    /// `main.rs:12`: `main.rs#L12`.
    fn line_of(&self, named: &str, path: &str) -> Option<String> {
        let (file, line) = named.split_once(':')?;
        let line = line.split(':').next()?;
        let (path, _) = path.split_once(':')?;
        let is_line = !line.is_empty() && line.bytes().all(|byte| byte.is_ascii_digit());
        // GitHub shows a Markdown file's lines only in its source.
        let source = if is_markdown(file) { "?plain=1" } else { "" };
        (is_line && self.files.contains(file)).then(|| format!("{path}{source}#L{line}"))
    }
}

/// A link that a Markdown file holds: its line, from 1, and its target.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Link {
    line: usize,
    target: String,
}

/// What a Markdown file holds for the check, as GitHub shows it.
#[derive(Debug, Default)]
struct Page {
    /// Its links, by line, but its images.
    links: Vec<Link>,
    /// What a link can name in it: the anchor that GitHub makes for each
    /// heading, and each that an `<a id>` or an `<a name>` sets.
    anchors: BTreeSet<String>,
}

impl Page {
    fn read(text: &str) -> Self {
        let line = |at: usize| text[..at].matches('\n').count() + 1;
        let mut reader = Reader::default();
        let parser = Parser::new_ext(text, GITHUB);
        for (_, definition) in parser.reference_definitions().iter() {
            reader.link(line(definition.span.start), &definition.dest);
        }
        let mut html = String::new();
        for (event, at) in parser.into_offset_iter() {
            match event {
                // What `[text][label]` names is checked where `[label]:` is.
                Event::Start(Tag::Link {
                    link_type: LinkType::Inline,
                    dest_url,
                    ..
                }) => reader.link(line(at.start), &dest_url),
                Event::Start(Tag::Image { .. }) => reader.images += 1,
                Event::End(TagEnd::Image) => reader.images -= 1,
                Event::Start(Tag::Heading { .. }) => reader.start_heading(),
                Event::End(TagEnd::Heading(_)) => reader.end_heading(),
                Event::Text(text) | Event::Code(text) => reader.text(&text),
                // A tag may start on one line and end on another.
                Event::Html(part) => html.push_str(&part),
                Event::End(TagEnd::HtmlBlock) => {
                    reader.html(line(at.start), &mem::take(&mut html));
                }
                Event::InlineHtml(tag) => reader.html(line(at.start), &tag),
                _ => {}
            }
        }
        // One in HTML that nothing ended ends with the file.
        reader.end_heading();
        reader.page.links.sort_by_key(|link| link.line);
        reader.page
    }
}

/// Reads a Markdown file, from its start to its end.
#[derive(Debug, Default)]
struct Reader {
    page: Page,
    /// The text of the heading that it is in, as far as it was read.
    heading: Option<String>,
    /// The anchor of each heading, and how many later ones repeat it.
    repeats: HashMap<String, usize>,
    /// How many images it is in. The text of one describes it: GitHub shows
    /// no link there, and makes no anchor of it.
    images: usize,
}

impl Reader {
    fn link(&mut self, line: usize, target: &str) {
        if self.images == 0 {
            self.page.links.push(Link {
                line,
                target: target.to_owned(),
            });
        }
    }

    fn text(&mut self, text: &str) {
        if self.images == 0
            && let Some(heading) = &mut self.heading
        {
            heading.push_str(text);
        }
    }

    fn start_heading(&mut self) {
        // One in HTML that nothing ended ends here.
        self.end_heading();
        self.heading = Some(String::new());
    }

    fn end_heading(&mut self) {
        let Some(text) = self.heading.take() else {
            return;
        };
        let first = slug(&text);
        let mut anchor = first.clone();
        while self.repeats.contains_key(&anchor) {
            let repeat = self.repeats.entry(first.clone()).or_default();
            *repeat += 1;
            anchor = format!("{first}-{repeat}");
        }
        self.repeats.insert(anchor.clone(), 0);
        self.page.anchors.insert(anchor);
    }

    /// Reads `html`, which starts on `line`: the link and the anchor of
    /// each `<a>`, and the headings, `<h1>` to `<h6>`.
    fn html(&mut self, line: usize, html: &str) {
        let mut rest = html;
        while let Some(at) = rest.find('<') {
            self.text(&without_entities(&rest[..at]));
            rest = &rest[at..];
            if rest.starts_with("<!--") {
                rest = rest.split_once("-->").map_or("", |(_, after)| after);
                continue;
            }
            let Some((tag, after)) = tag(rest) else {
                self.text("<");
                rest = &rest[1..];
                continue;
            };
            let line = line + html[..html.len() - rest.len()].matches('\n').count();
            rest = after;
            match tag.name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => self.start_heading(),
                "/h1" | "/h2" | "/h3" | "/h4" | "/h5" | "/h6" => self.end_heading(),
                "a" => {
                    for (name, value) in tag.attributes {
                        match name.as_str() {
                            "href" => self.link(line, &value),
                            "id" | "name" => {
                                self.page.anchors.insert(value);
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        self.text(&without_entities(rest));
    }
}

/// The anchor that GitHub makes of a heading's text, before a repeated
/// heading's number: it keeps `-` and what Ruby's `\p{Word}` matches, such
/// as letters, digits and `_`.
fn slug(text: &str) -> String {
    let kept = |c: char| {
        c == '-'
            || c.is_alphabetic()
            || matches!(
                c.general_category(),
                GeneralCategory::NonspacingMark
                    | GeneralCategory::SpacingMark
                    | GeneralCategory::EnclosingMark
                    | GeneralCategory::DecimalNumber
                    | GeneralCategory::ConnectorPunctuation
            )
    };
    let mut anchor = text.to_lowercase().replace(' ', "-");
    anchor.retain(kept);
    anchor
}

/// An HTML tag.
struct HtmlTag {
    /// Its name, in lower case, after a `/` when it ends an element.
    name: String,
    /// Its attributes: each one's name, in lower case, and its value, `""`
    /// when it has none.
    attributes: Vec<(String, String)>,
}

/// The tag that `html` starts with, if it starts with one, and what follows
/// it.
fn tag(html: &str) -> Option<(HtmlTag, &str)> {
    let html = html.strip_prefix('<')?;
    let slash = usize::from(html.starts_with('/'));
    if !html[slash..].starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let ends = |c: char| c.is_whitespace() || c == '>';
    let (name, mut rest) = html.split_at(slash + html[slash..].find(ends)?);
    let mut attributes = Vec::new();
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if let Some(after) = rest.strip_prefix('>') {
            let name = name.to_ascii_lowercase();
            return Some((HtmlTag { name, attributes }, after));
        }
        let (name, after) = rest.split_at(rest.find(|c| ends(c) || c == '=')?);
        rest = after.trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            (value, rest) = match after.chars().next()? {
                quote @ ('"' | '\'') => after[1..].split_once(quote)?,
                _ => after.split_at(after.find(ends)?),
            };
        }
        attributes.push((name.to_ascii_lowercase(), without_entities(value)));
    }
}

/// `html` with each entity, such as `&amp;`, made the character that it
/// stands for.
fn without_entities(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let name = |c: char| c.is_ascii_alphanumeric() || c == '#';
        let end = 1 + rest[1..].find(|c| !name(c)).unwrap_or(rest.len() - 1);
        let end = end + usize::from(rest[end..].starts_with(';'));
        // Markdown has HTML's entities, so its reader knows them all.
        for event in Parser::new(&rest[..end]) {
            if let Event::Text(text) = event {
                out.push_str(&text);
            }
        }
        rest = &rest[end..];
    }
    out + rest
}

/// The anchor of `anchors` nearest to `wanted`: the one with the fewest
/// characters to add, remove or change.
fn nearest<'a>(wanted: &str, anchors: &'a BTreeSet<String>) -> Option<&'a str> {
    anchors
        .iter()
        .filter(|anchor| !anchor.is_empty())
        .min_by_key(|anchor| distance(wanted, anchor))
        .map(String::as_str)
}

/// How many characters to add, remove or change to make `b` of `a`.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, from) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &to) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1)
                .min(row[j] + 1)
                .min(diagonal + usize::from(from != to));
            diagonal = above;
        }
    }
    row[b.len()]
}

/// Whether `target` names a page elsewhere, by its scheme, as `https://…` and
/// `mailto:…` do, or by its host, `//…`. A path such as `README.md:12` does
/// neither.
pub(crate) fn is_elsewhere(target: &str) -> bool {
    let is_scheme = |scheme: &str| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
    };
    target.starts_with("//")
        || target.split_once(':').is_some_and(|(scheme, rest)| {
            scheme.eq_ignore_ascii_case("mailto") || rest.starts_with("//") && is_scheme(scheme)
        })
}

/// `text` with each `%` and two hexadecimal digits made the byte they
/// stand for, as a browser reads a link; `text` itself if the bytes are not
/// UTF-8.
fn decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit));
        match hex.and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()) {
            Some(decoded) if byte == b'%' => {
                out.push(decoded);
                at += 3;
            }
            _ => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// The path that `path` names from `folder`, both from the root, or from
/// the root itself when `path` starts with `/`. `None` if it climbs above
/// the root.
fn resolved(folder: &str, path: &str) -> Option<String> {
    let (base, path) = match path.strip_prefix('/') {
        Some(path) => ("", path),
        None => (folder, path),
    };
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// The folder of `path`: `""` for the root.
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// Whether `path` names a Markdown file, by its extension.
fn is_markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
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

    /// The problems of a repository that holds the Markdown files
    /// `markdown`, by path and text, and the other files `others`.
    fn checked(markdown: &[(&str, &str)], others: &[&str]) -> Vec<String> {
        let files = markdown
            .iter()
            .map(|(path, _)| *path)
            .chain(others.iter().copied())
            .map(str::to_owned)
            .collect();
        problems(&files, "", &|path| {
            let file = markdown.iter().find(|(known, _)| *known == path);
            Ok(file.map_or("", |(_, text)| text).to_owned())
        })
    }

    /// The links of a file with the text `text`: each one's line and
    /// target.
    fn links(text: &str) -> Vec<(usize, String)> {
        let links = Page::read(text).links;
        links.into_iter().map(|l| (l.line, l.target)).collect()
    }

    fn anchors(text: &str) -> BTreeSet<String> {
        Page::read(text).anchors
    }

    fn one(problems: Vec<String>) -> String {
        assert_eq!(problems.len(), 1, "{problems:#?}");
        problems.into_iter().next().expect("one problem")
    }

    /// A document with headings, an anchor of its own and code, which the
    /// links of the tests below name.
    const ARCHITECTURE: &str = "\
# Architecture

## The dependency rule

Dependencies point inward.

## Security

<a id=\"rule-13\"></a>
Use cases authorize.

```md
## Not a heading
```
";

    #[test]
    fn a_link_that_resolves_passes() {
        let readme = "\
# Read me

See [the architecture](docs/architecture.md), [its rule](docs/architecture.md#the-dependency-rule),
[rule 13](docs/architecture.md#rule-13), [the docs](docs/), [the docs again](docs) and [this](#read-me).
[With a title](docs/architecture.md \"Architecture\"), [in brackets](<docs/architecture.md#security>),
[from the root](/docs/architecture.md), [here](./README.md#read-me), [the code](server/src/main.rs),
[the root](.), [escaped](docs/architecture\\.md) and [encoded](docs/architecture.md#the%2Ddependency-rule).

[guide]: docs/guide.md#a-guide
";
        let guide = "# A guide\n\nBack to [the read me](../README.md#read-me) and [security](architecture.md#security).\n";
        assert_eq!(
            checked(
                &[
                    ("README.md", readme),
                    ("docs/architecture.md", ARCHITECTURE),
                    ("docs/guide.md", guide),
                ],
                &["server/src/main.rs"],
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_link_to_a_missing_file_fails_with_its_file_line_and_link() {
        let gone = one(checked(
            &[("README.md", "# Read me\n\nSee [the guide](docs/gone.md).\n")],
            &["docs/architecture.md"],
        ));
        assert!(
            gone.starts_with(
                "README.md:3: `docs/gone.md` names docs/gone.md, which is not in the repository, \
                 so the link leads nowhere. Its path starts from the root, where README.md is:"
            ) && gone.ends_with(
                "point it at the file or the folder where it is now, or remove the link."
            ),
            "{gone}"
        );

        // A path starts from the folder of the file that holds the link.
        let beside = one(checked(
            &[
                ("docs/guide.md", "[Read me](README.md)\n"),
                ("README.md", ""),
            ],
            &[],
        ));
        assert!(
            beside.starts_with(
                "docs/guide.md:1: `README.md` names docs/README.md, which is not in the \
                 repository, so the link leads nowhere. Its path starts from docs/, where \
                 docs/guide.md is, or from the root when it starts with `/`:"
            ),
            "{beside}"
        );

        let above = one(checked(
            &[("docs/guide.md", "[Up](../../README.md)\n")],
            &[],
        ));
        assert!(
            above.starts_with(
                "docs/guide.md:1: `../../README.md` climbs above the repository's root"
            ) && above.contains("full address"),
            "{above}"
        );
    }

    #[test]
    fn a_link_to_a_missing_anchor_fails() {
        let misspelt = one(checked(
            &[
                (
                    "README.md",
                    "[The rule](docs/architecture.md#the-dependancy-rule)\n",
                ),
                ("docs/architecture.md", ARCHITECTURE),
            ],
            &[],
        ));
        assert!(
            misspelt.starts_with(
                "README.md:1: `docs/architecture.md#the-dependancy-rule` names the anchor \
                 #the-dependancy-rule, which docs/architecture.md does not have, so the link \
                 opens the file at its top."
            ) && misspelt.ends_with(
                "Link to one that it has, such as #the-dependency-rule, or remove the anchor."
            ),
            "the nearest anchor is the example: {misspelt}"
        );

        // A heading in code makes none.
        let in_code = one(checked(
            &[
                ("README.md", "[x](docs/architecture.md#not-a-heading)\n"),
                ("docs/architecture.md", ARCHITECTURE),
            ],
            &[],
        ));
        assert!(
            in_code.contains("names the anchor #not-a-heading"),
            "{in_code}"
        );

        let own = one(checked(&[("README.md", "Text\n\n[x](#nowhere)\n")], &[]));
        assert!(
            own.starts_with(
                "README.md:3: `#nowhere` names the anchor #nowhere, which README.md does not have"
            ) && own.ends_with("It has none: remove the anchor."),
            "{own}"
        );
    }

    #[test]
    fn a_repeated_headings_anchor_takes_a_number() {
        let guide = "# Guide\n\n## Example\n\n## Example\n\n### Example\n";
        let links = "[a](guide.md#example), [b](guide.md#example-1), [c](guide.md#example-2)\n";
        assert_eq!(
            checked(&[("guide.md", guide), ("links.md", links)], &[]),
            Vec::<String>::new()
        );

        let fourth = one(checked(
            &[
                ("guide.md", guide),
                ("links.md", "[d](guide.md#example-3)\n"),
            ],
            &[],
        ));
        assert!(fourth.contains("names the anchor #example-3"), "{fourth}");
    }

    #[test]
    fn a_link_in_code_is_not_checked() {
        let code = "\
```md
[x](gone.md)
```

~~~
[x](gone.md)
~~~

````md
```
[x](gone.md)
```
````

- A list:

  ```sh
  [x](gone.md)
  ```

Inline `[x](gone.md)`, and ``[x](gone.md) with a ` in it``.
";
        assert_eq!(checked(&[("README.md", code)], &[]), Vec::<String>::new());

        let after = one(checked(
            &[("README.md", &format!("{code}\n[x](gone.md)\n"))],
            &[],
        ));
        assert!(
            after.starts_with("README.md:23: `gone.md` names gone.md"),
            "after the code, links are checked again: {after}"
        );
    }

    #[test]
    fn a_link_is_read_as_github_reads_it() {
        for (text, expected) in [
            // A backtick that nothing closes in its item, its cell or its
            // paragraph hides none of the next one's links.
            ("- The ` key\n- [x](a.md) `", &[(2, "a.md")][..]),
            ("| a | b |\n|---|---|\n| ` | [x](a.md) ` |", &[(3, "a.md")]),
            ("The ` key\n\n[x](a.md) `", &[(3, "a.md")]),
            // A line of a paragraph that looks like another block.
            ("See [the check of\n#269](a.md)", &[(1, "a.md")]),
            ("See [the port\n5432. It](a.md)", &[(1, "a.md")]),
            // An escaped `!` makes no image.
            ("\\![x](a.md) ![y](b.png)", &[(1, "a.md")]),
            // The text of an image shows no link.
            ("![An [x](a.md) image](b.png)", &[]),
            // A fence ends with the item that holds it.
            ("- ```\n  [x](a.md)\n\n[y](b.md)", &[(4, "b.md")]),
            // Code by its indentation, and HTML, whose text is not Markdown.
            ("Text\n\n    [x](a.md)", &[]),
            ("<div>\n[x](a.md)\n</div>", &[]),
            ("<div>\n\n[x](a.md)\n\n</div>", &[(3, "a.md")]),
        ] {
            let expected: Vec<_> = expected
                .iter()
                .map(|(line, to)| (*line, (*to).to_owned()))
                .collect();
            assert_eq!(links(text), expected, "{text}");
        }
    }

    #[test]
    fn an_external_link_is_not_checked() {
        let external = "\
[a](https://example.com/gone.md#nowhere), [b](http://example.com), [c](mailto:someone@example.com),
[d](//example.com/gone), [e](ftp://example.com/gone) and <https://example.com/gone>.

[f]: https://example.com/gone
";
        assert_eq!(
            checked(&[("README.md", external)], &[]),
            Vec::<String>::new()
        );

        // An address that something stands before is read as a path.
        let path = one(checked(
            &[("README.md", "[x](<see https://example.com>)\n")],
            &[],
        ));
        assert!(
            path.starts_with("README.md:1: `see https://example.com` names see https:/example.com"),
            "{path}"
        );
    }

    #[test]
    fn a_link_to_a_file_that_is_not_markdown_needs_only_the_file() {
        let code = "[The binary](server/src/main.rs), [a line](server/src/main.rs#L10), \
                    [a service](docker-compose.yml#services)\n";
        let others = ["server/src/main.rs", "docker-compose.yml"];
        assert_eq!(
            checked(&[("README.md", code)], &others),
            Vec::<String>::new()
        );

        let gone = one(checked(
            &[("README.md", "[A line](server/src/gone.rs#L10)\n")],
            &others,
        ));
        assert!(
            gone.starts_with(
                "README.md:1: `server/src/gone.rs#L10` names server/src/gone.rs, which is not in \
                 the repository"
            ),
            "{gone}"
        );
    }

    #[test]
    fn a_link_that_names_a_line_as_an_editor_does_fails_and_says_how() {
        let lines = "[a](README.md:3), [b](Makefile:12:5), [c](Makefile:all) and [d](gone.rs:12)\n";
        let found = checked(&[("docs/README.md", lines)], &["docs/Makefile"]);
        assert_eq!(found.len(), 4, "{found:#?}");
        assert!(
            found[0].starts_with(
                "docs/README.md:1: `README.md:3` names docs/README.md:3, which is not in the \
                 repository"
            ) && found[0].ends_with("in the anchor, as README.md?plain=1#L3 does."),
            "{found:#?}"
        );
        assert!(found[1].ends_with("as Makefile#L12 does."), "{found:#?}");
        assert!(found[2].ends_with("or remove the link."), "{found:#?}");
        assert!(found[3].ends_with("or remove the link."), "{found:#?}");
    }

    #[test]
    fn a_problem_takes_one_line_of_the_log() {
        // CI's log reads a command, `::error::`, from the start of a line.
        let found = one(checked(
            &[("README.md", "[x](a%0A::error::b.md%1B[0m)\n")],
            &[],
        ));
        assert!(
            found.contains("names a\\n::error::b.md\\u{1b}[0m, which is not"),
            "{found}"
        );
    }

    #[test]
    fn an_image_is_not_checked_but_a_link_around_it_is() {
        let images = "![A diagram](gone.png)\n\n[![A badge](gone.svg)](docs/gone.md)\n";
        let found = one(checked(&[("README.md", images)], &[]));
        assert!(
            found.starts_with("README.md:3: `docs/gone.md` names docs/gone.md"),
            "{found}"
        );
    }

    #[test]
    fn a_link_reference_definition_is_checked_where_it_is() {
        let definitions = "\
See [the guide][guide], [guide] and the note.[^1]

[guide]: <docs/gone.md> \"The guide\"
[^1]: Footnote.
";
        let found = one(checked(&[("README.md", definitions)], &[]));
        assert!(
            found.starts_with("README.md:3: `docs/gone.md` names docs/gone.md"),
            "{found}"
        );

        // In a quote or a list, over two lines, and one that nothing uses.
        let places = "> [a]: a.md\n\n- [b]: b.md\n\n[c]:\n  c.md\n";
        assert_eq!(
            links(places),
            [(1, "a.md"), (3, "b.md"), (5, "c.md")].map(|(line, to)| (line, to.to_owned()))
        );

        // GitHub shows these lines as they are, and links nothing: text
        // after the target that is no title, as in a citation, or a line
        // that continues a paragraph.
        let citations = "\
See the grant [1] and the guide [2].

[1]: RFC 6749, section 4.4
[2]: docs/gone.md 'The guide'
";
        assert_eq!(links(citations), []);
    }

    #[test]
    fn a_link_with_a_query_needs_only_the_file() {
        // `?plain=1` shows the file's source, whose anchors are its lines.
        let source = "# Read me\n\n[Line 3](README.md?plain=1#L3)\n";
        assert_eq!(checked(&[("README.md", source)], &[]), Vec::<String>::new());

        let gone = one(checked(
            &[("README.md", "[Line 3](docs/gone.md?plain=1#L3)\n")],
            &[],
        ));
        assert!(
            gone.starts_with("README.md:1: `docs/gone.md?plain=1#L3` names docs/gone.md"),
            "{gone}"
        );
    }

    #[test]
    fn a_link_must_match_the_case_of_its_file_and_its_anchor() {
        let readme = "# Read me\n\n[x](readme.md), [y](#Read-Me)\n";
        let found = checked(&[("README.md", readme)], &[]);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].contains("`readme.md` names readme.md, which is not in the repository"));
        assert!(found[1].contains("`#Read-Me` names the anchor #Read-Me"));
    }

    #[test]
    fn a_heading_makes_its_anchor_as_github_does() {
        for (heading, anchor) in [
            ("Architecture", "architecture"),
            ("The `Authorizer` port", "the-authorizer-port"),
            ("`_sqlx_migrations`", "_sqlx_migrations"),
            (
                "Rule 13: use cases authorize",
                "rule-13-use-cases-authorize",
            ),
            ("[0.1.0] - 2026-12-11", "010---2026-12-11"),
            ("What's new?", "whats-new"),
            (
                "**Bold**, _emphasis_ and snake_case",
                "bold-emphasis-and-snake_case",
            ),
            ("A [link](other.md#x) in it", "a-link-in-it"),
            ("A logo: ![logo](logo.png)", "a-logo-"),
            ("<code>HTML</code> tags", "html-tags"),
            ("C# & F#", "c--f"),
            ("Closed ##", "closed"),
            ("Ünïcödé Straße", "ünïcödé-straße"),
            ("Q&amp;A on `Vec&lt;T&gt;`", "qa-on-veclttgt"),
            ("Vec&lt;T&gt; and Step&nbsp;1", "vect-and-step1"),
            ("&#35;1 &#x41;&#X42; &unknown;", "1-ab-unknown"),
            ("_sqlx_migrations and *", "_sqlx_migrations-and-"),
            ("[Verus][proofs] proofs", "verus-proofs"),
            ("10 m² in ~~one~~ step", "10-m-in-one-step"),
            ("⚠️ Cafe\u{301} №1", "\u{fe0f}-cafe\u{301}-1"),
        ] {
            assert_eq!(
                anchors(&format!("## {heading}\n\n[proofs]: proofs.md\n")),
                BTreeSet::from([anchor.to_owned()]),
                "{heading}"
            );
        }
        // Not headings.
        for line in ["#hashtag", "    # Indented: code", "####### Seven"] {
            assert_eq!(anchors(line), BTreeSet::new(), "{line}");
        }
    }

    #[test]
    fn a_setext_heading_makes_its_anchor() {
        let guide = "\
Setup
=====

Setup
-----

A heading of
two lines
---------

- A list item, then a rule
---

---
After a rule

## Setup
";
        assert_eq!(
            anchors(guide),
            // GitHub drops a line's end, as it does punctuation.
            BTreeSet::from(
                ["a-heading-oftwo-lines", "setup", "setup-1", "setup-2"].map(str::to_owned)
            )
        );
    }

    #[test]
    fn a_heading_in_html_makes_its_anchor() {
        let readme = "\
<h1 align=\"center\">Q&amp;A <img alt=\"logo\" src=\"logo.png\"></h1>

## Q&A

<h2>

**Bold** and [linked](docs/)

</h2>

<!-- <h2>Hidden</h2> -->
Text.
";
        assert_eq!(
            anchors(readme),
            BTreeSet::from(["bold-and-linked", "qa", "qa-"].map(str::to_owned))
        );
        // One that nothing ends, ends with the next one or with the file.
        assert_eq!(
            anchors("<h2>One\n<h3>Two\n"),
            BTreeSet::from(["one", "two"].map(str::to_owned))
        );
    }

    #[test]
    fn an_html_comment_holds_no_link_and_no_anchor() {
        let readme = "\
# Read me

<!-- [x](gone.md)
## Hidden
<a id=\"hidden-too\"></a> -->
Text <!-- [y](gone.md) --> and `<!--` [z](#hidden), [w](#hidden-too).
";
        let found = checked(&[("README.md", readme)], &[]);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].starts_with("README.md:6: `#hidden` names the anchor #hidden"));
        assert!(found[1].starts_with("README.md:6: `#hidden-too` names the anchor #hidden-too"));
    }

    #[test]
    fn an_a_tag_makes_an_anchor_and_a_link() {
        let tags = "\
<a id=\"custom\"></a>

Text <A NAME='old-name' title=\"a > b\">here</A>, <a id=bare>there</a>.

`<a id=\"in-code\">`, <abbr id=\"abbr\"> and <b id=\"b\">.
";
        assert_eq!(
            anchors(tags),
            BTreeSet::from(["bare", "custom", "old-name"].map(str::to_owned))
        );

        let html = "\
<p>
  <!-- <a href=\"hidden.md\"> -->
  <a class=\"button\"
     href=\"a.md?x=1&amp;y=2\">A</a>
</p>

See <a href=b.md>B</a> and `<a href=\"in-code.md\">`.
";
        assert_eq!(
            links(html),
            [(3, "a.md?x=1&y=2"), (7, "b.md")].map(|(line, to)| (line, to.to_owned()))
        );
    }

    #[test]
    fn the_check_reads_the_files_git_tracks_and_the_new_ones_it_does_not_ignore() {
        let fixture = crate::Fixture::new();
        fixture.write(".gitignore", "/target\n/data/\n/SCRATCH.md\n");
        fixture.write(
            "README.md",
            "# Read me\n\n[The guide](docs/guide.md#guide)\n",
        );
        fixture.write("docs/guide.md", "# Guide\n\n[Notes](../SCRATCH.md)\n");
        fixture.write("docs/new.md", "[Gone](gone.md)\n");
        fixture.write("SCRATCH.md", "Notes, never committed: [gone](gone.md)\n");
        fixture.write("target/debug/build.md", "[Gone](gone.md)\n");
        fixture.write("data/files/upload.md", "[Gone](gone.md)\n");

        // Without git, every file of the working tree but the build's and
        // the uploads.
        let walked = check(&fixture.0);
        assert_eq!(walked.len(), 2, "{walked:#?}");
        assert!(walked[0].starts_with("SCRATCH.md:1: `gone.md` names gone.md"));
        assert!(walked[1].starts_with("docs/new.md:1: `gone.md` names docs/gone.md"));

        let git = |args: &[&str]| crate::affected::git(&fixture.0, args).expect("git runs");
        git(&["init", "-q"]);
        git(&["add", ".gitignore", "README.md", "docs/guide.md"]);
        let found = check(&fixture.0);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with(
                "docs/guide.md:3: `../SCRATCH.md` names SCRATCH.md, which is not in the repository"
            ),
            "git ignores it, so GitHub would not have it: {found:#?}"
        );
        assert!(
            found[1].starts_with("docs/new.md:1: `gone.md` names docs/gone.md"),
            "a new file is checked before it is added: {found:#?}"
        );

        // A file that git tracks, but that is gone, is gone.
        fs::remove_file(fixture.0.join("docs/guide.md")).expect("remove the guide");
        let removed = check(&fixture.0);
        assert!(
            removed[0].starts_with("README.md:3: `docs/guide.md#guide` names docs/guide.md, which is not in the repository"),
            "{removed:#?}"
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_one_more_problem() {
        let fixture = crate::Fixture::new();
        fixture.write("README.md", "[Café](latin-1.md#cafe) and [gone](gone.md)\n");
        fs::write(fixture.0.join("latin-1.md"), b"# Caf\xe9\n").expect("write a file");
        let found = check(&fixture.0);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(found[0].starts_with("README.md:1: `gone.md` names gone.md"));
        assert!(
            found[1].starts_with("Could not read ") && found[1].contains("latin-1.md: "),
            "{found:#?}"
        );
    }

    /// Its files may link to those that the project alone has.
    #[test]
    fn a_new_projects_files_are_checked_in_the_project() {
        let guide = "[The API](../server/README.md)\n";
        let files = [
            ("cargo-bento/template/docs/guide.md", guide),
            ("cargo-bento/template.md", guide),
            (
                "README.md",
                "[A new project's](cargo-bento/template/docs/guide.md#none)\n",
            ),
        ];
        let found = checked(&files, &[]);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with("README.md:1: `cargo-bento/template/docs/guide.md#none` names"),
            "a link to one is checked: {found:#?}"
        );
        assert!(
            found[1].starts_with("cargo-bento/template.md:1: `../server/README.md` names"),
            "{found:#?}"
        );

        // From the repository's root, which holds the workspace in a folder.
        let fixture = crate::Fixture::new();
        fixture.write("api/cargo-bento/template/README.md", "[Gone](gone.md)\n");
        fixture.write("api/README.md", "[Gone](gone.md)\n");
        crate::affected::git(&fixture.0, &["init", "-q"]).expect("git runs");
        let found = one(check(&fixture.0.join("api")));
        assert!(found.starts_with("api/README.md:1: "), "{found}");
    }

    #[test]
    fn a_workspace_in_a_folder_of_its_repository_links_to_the_rest_of_it() {
        let fixture = crate::Fixture::new();
        fixture.write("README.md", "# Monorepo\n");
        fixture.write("web/README.md", "# Web\n\n[The API](../api/README.md)\n");
        fixture.write(
            "api/README.md",
            "# API\n\n[The web](../web/README.md#web), [from the top](/web/README.md) and \
             [gone](../gone.md)\n\n[No heading of it](../web/README.md#wbe)\n",
        );
        // Not the workspace's to fix, nor read, since no link names it.
        fixture.write("web/notes.md", "[Gone](gone.md)\n");
        fs::write(fixture.0.join("web/latin-1.md"), b"caf\xe9").expect("write a file");
        crate::affected::git(&fixture.0, &["init", "-q"]).expect("git runs");

        // As GitHub reads them: from the repository's root, and only the
        // workspace's own files.
        let found = check(&fixture.0.join("api"));
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with(
                "api/README.md:3: `../gone.md` names gone.md, which is not in the repository"
            ),
            "{found:#?}"
        );
        assert!(
            found[1].starts_with("api/README.md:5: `../web/README.md#wbe` names the anchor #wbe")
                && found[1].contains("such as #web,"),
            "{found:#?}"
        );
    }
}
