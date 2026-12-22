//! The links of the Markdown files resolve, anchors included, as
//! [docs/AGENTS.md](../../docs/AGENTS.md) asks
//! ([ADR 0089](../../docs/adr/0089-check-that-markdown-links-resolve.md)).
//!
//! The check reads each Markdown file of the repository, `*.md`: each that
//! git tracks, and each new one that it does not ignore. Outside fenced
//! code, code spans and HTML comments, it reads each inline link,
//! `[text](target)`, and each link reference definition, `[label]:
//! target`, and checks its target:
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
//! It skips images; a target with a scheme, such as `https:` or `mailto:`,
//! or one that starts with `//`, which only the network could check; and
//! an anchor on a file that is not Markdown, such as a line's, `#L10`.
//!
//! Where git cannot list the files, as in a copy of the tree without its
//! `.git`, the check reads every file of the working tree but what git and
//! the build write, and other checkouts.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Component, Path},
};

/// Folders that hold none of the repository's files, read where git cannot
/// list them: what git and the build write.
const SKIPPED: &[&str] = &[".git", "target", "node_modules"];

/// A Markdown file: its path from the root, with `/` between folders, and
/// its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Markdown {
    pub path: String,
    pub text: String,
}

/// Checks the links of the Markdown files under `root`, against the files
/// of its repository, which may hold it in a folder. Returns one message
/// per problem; each names the file, from the repository's root, the line
/// and the link, and says how to fix it. A file that it cannot read is one
/// more problem, and the others are still reported.
pub fn check(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    // The workspace may be in a folder of its repository, as `cargo xtask
    // affected` allows. GitHub reads a link from the repository's root, so
    // the check names its files from there, and reads the workspace's own
    // Markdown files.
    let (top, prefix) = match (
        crate::affected::git(root, &["rev-parse", "--show-cdup"]),
        crate::affected::git(root, &["rev-parse", "--show-prefix"]),
    ) {
        (Ok(up), Ok(prefix)) => (root.join(up.trim_end()), prefix.trim_end().to_owned()),
        _ => (root.to_path_buf(), String::new()),
    };
    let files = files(&top, &mut found);
    let mut markdown = Vec::new();
    for path in files
        .iter()
        .filter(|path| path.starts_with(&prefix) && is_markdown(path))
    {
        let full = top.join(path);
        match fs::read_to_string(&full) {
            Ok(text) => markdown.push(Markdown {
                path: path.clone(),
                text,
            }),
            // A folder holds no links, whatever its name.
            Err(_) if full.is_dir() => {}
            Err(err) => found.push(could_not_read(&full, &err)),
        }
    }
    found.extend(problems(&markdown, &files));
    found
}

/// The repository's files, from the root, with `/` between folders: each
/// that git tracks, and each new one that it does not ignore, that the
/// working tree holds. Where git cannot list them, every file of the
/// working tree but those in [`SKIPPED`] and in other checkouts.
fn files(root: &Path, unreadable: &mut Vec<String>) -> BTreeSet<String> {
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
/// `files`, and what it could not read to `unreadable`. It skips the
/// folders in [`SKIPPED`], and one with a `.git` of its own, which is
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
                let name = entry.file_name();
                let skipped = name.to_str().is_some_and(|name| SKIPPED.contains(&name));
                if !skipped && !entry.path().join(".git").exists() {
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
    format!(
        "Could not read {}: {err}. Make it readable, or remove it.",
        path.display()
    )
}

/// What is wrong with the links of `markdown`, each Markdown file of a
/// repository whose files are `files`, by their paths from the root.
pub fn problems(markdown: &[Markdown], files: &BTreeSet<String>) -> Vec<String> {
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
        texts: markdown
            .iter()
            .map(|file| (file.path.as_str(), file.text.as_str()))
            .collect(),
        anchors: HashMap::new(),
    };
    let mut found = Vec::new();
    for file in markdown {
        for link in links(&file.text) {
            if let Some(problem) = repository.problem(&file.path, &link.target) {
                found.push(format!("{}:{}: {problem}", file.path, link.line));
            }
        }
    }
    found
}

/// What a link can name: the repository's files and folders, the text of
/// its Markdown files, and the anchors of those read so far.
struct Repository<'a> {
    files: &'a BTreeSet<String>,
    /// Each folder that holds a file, the root, `""`, included.
    folders: BTreeSet<String>,
    texts: HashMap<&'a str, &'a str>,
    anchors: HashMap<String, BTreeSet<String>>,
}

impl Repository<'_> {
    /// What is wrong with the link to `target` that the file at `from`
    /// holds, if anything.
    fn problem(&mut self, from: &str, target: &str) -> Option<String> {
        if target.is_empty() || target.starts_with("//") || has_scheme(target) {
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
            return Some(format!(
                "`{target}` names {named}, which is not in the repository, so the link leads \
                 nowhere. Its path starts {start}: point it at the file or the folder where it \
                 is now, or remove the link."
            ));
        }
        let anchor = decoded(anchor?);
        if anchor.is_empty() || query || !is_markdown(&named) || !self.files.contains(&named) {
            return None;
        }
        // A file that could not be read is a problem of its own.
        let text = *self.texts.get(named.as_str())?;
        let known = self
            .anchors
            .entry(named.clone())
            .or_insert_with(|| anchors(text));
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
}

/// A link that a Markdown file holds: its line, from 1, and its target as
/// written, without the angle brackets that may hold it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Link {
    line: usize,
    target: String,
}

/// The links of `text`, in the order of their lines, but images and those
/// in code or in HTML comments.
fn links(text: &str) -> Vec<Link> {
    let prose = without_spans(&without_comments(&without_fences(text)));
    let bytes = prose.as_bytes();
    let starts: Vec<usize> = std::iter::once(0)
        .chain(prose.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line = |at: usize| starts.partition_point(|&start| start <= at);

    let mut found = Vec::new();
    // Each `[` that may open a link's text: whether it opens an image's.
    let mut openers: Vec<bool> = Vec::new();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            // An escaped character opens and closes nothing.
            b'\\' => at += 1,
            b'\n' if starts_block(&prose[at + 1..]) => openers.clear(),
            b'[' => openers.push(at > 0 && bytes[at - 1] == b'!'),
            b']' => {
                if let Some(image) = openers.pop()
                    && bytes.get(at + 1) == Some(&b'(')
                    && let Some((start, target, end)) = inline_target(&prose, at + 1)
                {
                    if !image {
                        found.push(Link {
                            line: line(start),
                            target,
                        });
                        // A link holds no other: the brackets before it
                        // open none.
                        openers.clear();
                    }
                    at = end;
                    continue;
                }
            }
            _ => {}
        }
        at += 1;
    }
    for (number, text) in prose.lines().enumerate() {
        if let Some(target) = definition(text) {
            found.push(Link {
                line: number + 1,
                target,
            });
        }
    }
    found.sort_by_key(|link| link.line);
    found
}

/// Whether the line that `rest` starts with ends the inline text before it:
/// a blank line, or one that starts a heading, a quote, a table's row or a
/// list's item.
fn starts_block(rest: &str) -> bool {
    let line = rest.split('\n').next().unwrap_or_default().trim_start();
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    line.is_empty()
        || line.starts_with(['#', '>', '|'])
        || ["- ", "* ", "+ "]
            .iter()
            .any(|marker| line.starts_with(marker))
        || (digits > 0 && (line[digits..].starts_with(". ") || line[digits..].starts_with(") ")))
}

/// The target of the inline link whose `(` is at `open` in `text`: where it
/// starts, what it is, without angle brackets or the backslashes that
/// escape, and where the link ends. `None` if no link starts there.
fn inline_target(text: &str, open: usize) -> Option<(usize, String, usize)> {
    let bytes = text.as_bytes();
    let start = after_space(bytes, open + 1);
    let (from, to, mut at) = if bytes.get(start) == Some(&b'<') {
        let mut at = start + 1;
        loop {
            match *bytes.get(at)? {
                b'>' => break,
                b'<' | b'\n' => return None,
                b'\\' => at += 2,
                _ => at += 1,
            }
        }
        (start + 1, at, at + 1)
    } else {
        let mut at = start;
        let mut depth = 0_usize;
        while let Some(&byte) = bytes.get(at) {
            match byte {
                b'\\' => at += 1,
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                byte if byte.is_ascii_whitespace() || byte.is_ascii_control() => break,
                _ => {}
            }
            at += 1;
        }
        let at = at.min(bytes.len());
        (start, at, at)
    };
    // A title, in quotes or in parentheses, after white space.
    let spaced = after_space(bytes, at);
    let close = match bytes.get(spaced) {
        Some(b'"') => Some(b'"'),
        Some(b'\'') => Some(b'\''),
        Some(b'(') => Some(b')'),
        _ => None,
    };
    if spaced > at
        && let Some(close) = close
    {
        at = spaced + 1;
        loop {
            match *bytes.get(at)? {
                byte if byte == close => break,
                b'\\' => at += 2,
                _ => at += 1,
            }
        }
        at += 1;
    }
    let end = after_space(bytes, at);
    (bytes.get(end) == Some(&b')')).then(|| (from, unescaped(&text[from..to]), end + 1))
}

/// Where the white space from `at` ends: spaces and tabs, and one line break
/// at most.
fn after_space(bytes: &[u8], mut at: usize) -> usize {
    let mut broken = false;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b' ' | b'\t' | b'\r' => {}
            b'\n' if !broken => broken = true,
            _ => break,
        }
        at += 1;
    }
    at
}

/// The target of the link reference definition on `line`, `[label]:
/// target`, if it holds one, without the angle brackets that may hold it. A
/// footnote's, `[^label]:`, is none.
fn definition(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let label = line[indent..].strip_prefix('[')?;
    if label.starts_with('^') {
        return None;
    }
    let bytes = label.as_bytes();
    let mut at = 0;
    loop {
        match *bytes.get(at)? {
            b']' => break,
            b'[' => return None,
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
    if at == 0 {
        return None;
    }
    let rest = label.get(at + 1..)?.strip_prefix(':')?.trim_start();
    let (target, after) = match rest.strip_prefix('<') {
        Some(inside) => inside.split_once('>')?,
        None => match rest.find(char::is_whitespace).unwrap_or(rest.len()) {
            0 => return None,
            end => rest.split_at(end),
        },
    };
    // A title may follow, after white space. Other text makes the line
    // text, as a citation, `[1]: RFC 6749`, is.
    let title = after.trim_start();
    let titled = title.len() < after.len() && title.starts_with(['"', '\'', '(']);
    (title.is_empty() || titled).then(|| unescaped(target))
}

/// `text` with each fenced code block, its fences included, made spaces,
/// its line breaks kept, so that each line stays where it was.
fn without_fences(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    // The fence that opened the block that the line is in: its character,
    // and how many of it.
    let mut fence: Option<(char, usize)> = None;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let run = |marker: char| trimmed.len() - trimmed.trim_start_matches(marker).len();
        let code = match fence {
            Some((marker, length)) => {
                let closing = run(marker);
                if closing >= length && trimmed[closing..].trim().is_empty() {
                    fence = None;
                }
                true
            }
            None => {
                // A backtick fence's info string holds no backtick.
                fence = ['`', '~']
                    .into_iter()
                    .map(|marker| (marker, run(marker)))
                    .find(|&(marker, length)| {
                        length >= 3 && (marker == '~' || !trimmed[length..].contains('`'))
                    });
                fence.is_some()
            }
        };
        if code {
            kept.extend(line.chars().map(|c| if c == '\n' { c } else { ' ' }));
        } else {
            kept.push_str(line);
        }
    }
    kept
}

/// `text` with each code span made spaces, its line breaks kept, as
/// [`without_fences`] does with blocks.
fn without_spans(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut kept = chars.clone();
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        match c {
            '\\' => at += 2,
            '`' => {
                let run = ticks(&chars, at);
                match closing(&chars, at + run, run) {
                    Some(close) => {
                        for c in &mut kept[at..close + run] {
                            if *c != '\n' {
                                *c = ' ';
                            }
                        }
                        at = close + run;
                    }
                    None => at += run,
                }
            }
            _ => at += 1,
        }
    }
    kept.into_iter().collect()
}

/// `text` with each HTML comment, `<!-- … -->`, made spaces, its line
/// breaks kept, as [`without_fences`] does with blocks. One in a code span
/// is code, and one that is not closed is text.
fn without_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut kept = chars.clone();
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        match c {
            '\\' => at += 2,
            '`' => {
                let run = ticks(&chars, at);
                at = closing(&chars, at + run, run).map_or(at + run, |close| close + run);
            }
            '<' if chars[at..].starts_with(&['<', '!', '-', '-']) => {
                let end =
                    (at + 2..chars.len()).find(|&end| chars[end..].starts_with(&['-', '-', '>']));
                match end {
                    Some(end) => {
                        for c in &mut kept[at..end + 3] {
                            if *c != '\n' {
                                *c = ' ';
                            }
                        }
                        at = end + 3;
                    }
                    None => at += 1,
                }
            }
            _ => at += 1,
        }
    }
    kept.into_iter().collect()
}

/// How many backticks start at `at`.
fn ticks(chars: &[char], at: usize) -> usize {
    chars
        .get(at..)
        .unwrap_or_default()
        .iter()
        .take_while(|&&c| c == '`')
        .count()
}

/// Where the run of `run` backticks that closes a code span starts, from
/// `from`, before its paragraph ends.
fn closing(chars: &[char], mut from: usize, run: usize) -> Option<usize> {
    while let Some(&c) = chars.get(from) {
        match c {
            '`' => {
                let length = ticks(chars, from);
                if length == run {
                    return Some(from);
                }
                from += length;
            }
            '\n' => {
                let next = chars.get(from + 1..).unwrap_or_default();
                let line = next.split(|&c| c == '\n').next().unwrap_or_default();
                if line.iter().all(|c| c.is_whitespace()) {
                    return None;
                }
                from += 1;
            }
            _ => from += 1,
        }
    }
    None
}

/// The anchors of the Markdown file whose text is `text`: GitHub's, for
/// each of its headings, and each that an `<a id>` or an `<a name>` sets.
fn anchors(text: &str) -> BTreeSet<String> {
    let shown = without_comments(&without_fences(text));
    let lines: Vec<&str> = shown.lines().collect();
    let mut anchors = BTreeSet::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let headings =
        (0..lines.len()).filter_map(|at| heading(lines[at]).or_else(|| setext(&lines, at)));
    for content in headings {
        let anchor = slug(&plain(content));
        let repeats = seen.entry(anchor.clone()).or_default();
        anchors.insert(match *repeats {
            0 => anchor,
            repeat => format!("{anchor}-{repeat}"),
        });
        *repeats += 1;
    }
    anchors.extend(named(&without_spans(&shown)));
    anchors
}

/// The content of the setext heading whose text is the line at `at` of
/// `lines`, `Title` over a line of `=` or `-`, if it is one. One of more
/// than one line makes none, rather than a guess.
fn setext<'a>(lines: &[&'a str], at: usize) -> Option<&'a str> {
    let underline = lines.get(at + 1)?;
    let marks = underline.trim();
    let indent = underline.len() - underline.trim_start_matches(' ').len();
    let underlined = indent <= 3
        && !marks.is_empty()
        && (marks.chars().all(|c| c == '=') || marks.chars().all(|c| c == '-'));
    let first = at
        .checked_sub(1)
        .is_none_or(|before| !paragraph(lines[before]));
    (underlined && first && paragraph(lines[at])).then(|| lines[at].trim())
}

/// Whether `line` can be a line of a paragraph: text that starts no other
/// block, such as a heading, a quote, a list's item, a table's row, HTML or
/// a rule.
fn paragraph(line: &str) -> bool {
    let indent = line.len() - line.trim_start_matches(' ').len();
    let text = line.trim();
    let marks: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let rule = marks.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|&mark| marks.iter().all(|&c| c == mark));
    indent <= 3 && !starts_block(text) && !text.starts_with('<') && !rule
}

/// The content of the heading on `line`, `## Heading`, without the `#`s
/// around it, if `line` is one.
fn heading(line: &str) -> Option<&str> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let marked = &line[indent..];
    let level = marked.len() - marked.trim_start_matches('#').len();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &marked[level..];
    if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    let content = rest.trim_matches([' ', '\t', '\r']);
    // A closing run of `#`s, after a space, or alone.
    let open = content.trim_end_matches('#');
    Some(if open.is_empty() || open.ends_with([' ', '\t']) {
        open.trim_end_matches([' ', '\t'])
    } else {
        content
    })
}

/// The text of a heading, as GitHub shows it: what its code spans hold and
/// its links' text, and none of its images, HTML tags, the backslashes that
/// escape, or the underscores of emphasis.
fn plain(content: &str) -> String {
    let chars: Vec<char> = content.chars().collect();
    let mut text = String::new();
    let mut at = 0;
    while let Some(&c) = chars.get(at) {
        match c {
            '\\' if chars.get(at + 1).is_some_and(char::is_ascii_punctuation) => {
                text.push(chars[at + 1]);
                at += 2;
            }
            '`' => {
                let run = ticks(&chars, at);
                match closing(&chars, at + run, run) {
                    Some(close) => {
                        let code: String = chars[at + run..close].iter().collect();
                        let padded = code.len() > 2
                            && code.starts_with(' ')
                            && code.ends_with(' ')
                            && !code.trim().is_empty();
                        text.push_str(if padded {
                            &code[1..code.len() - 1]
                        } else {
                            &code
                        });
                        at = close + run;
                    }
                    None => {
                        text.extend(&chars[at..at + run]);
                        at += run;
                    }
                }
            }
            '!' if chars.get(at + 1) == Some(&'[') => match link_end(&chars, at + 1) {
                Some((_, end)) => at = end,
                None => {
                    text.push(c);
                    at += 1;
                }
            },
            '[' => match link_end(&chars, at) {
                Some((close, end)) => {
                    text.push_str(&plain(&chars[at + 1..close].iter().collect::<String>()));
                    at = end;
                }
                None => {
                    text.push(c);
                    at += 1;
                }
            },
            '<' => {
                let length = chars[at..].iter().position(|&c| c == '>');
                let inside: String = length.map_or_else(String::new, |length| {
                    chars[at + 1..at + length].iter().collect()
                });
                let spaced = inside.contains(char::is_whitespace);
                match length {
                    // An autolink shows its address.
                    Some(length) if !spaced && (has_scheme(&inside) || inside.contains('@')) => {
                        text.push_str(&inside);
                        at += length + 1;
                    }
                    Some(length)
                        if inside.starts_with(|c: char| {
                            c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')
                        }) =>
                    {
                        at += length + 1;
                    }
                    _ => {
                        text.push(c);
                        at += 1;
                    }
                }
            }
            '&' => match entity(&chars[at..]) {
                Some((decoded, length)) => {
                    text.push(decoded);
                    at += length;
                }
                None => {
                    text.push(c);
                    at += 1;
                }
            },
            '_' => {
                let run = chars[at..].iter().take_while(|&&c| c == '_').count();
                let before = at.checked_sub(1).and_then(|before| chars.get(before));
                let after = chars.get(at + run);
                if before.is_some_and(|c| c.is_alphanumeric())
                    && after.is_some_and(|c| c.is_alphanumeric())
                {
                    text.extend(std::iter::repeat_n('_', run));
                }
                at += run;
            }
            _ => {
                text.push(c);
                at += 1;
            }
        }
    }
    text
}

/// The character that the HTML entity at the start of `chars` stands for,
/// and the entity's length: one by number, `&#35;` or `&#x23;`, or one of
/// the names that text needs most, `&amp;`, `&lt;`, `&gt;`, `&quot;`,
/// `&apos;` and `&nbsp;`. `None` for any other, which stays as it is.
fn entity(chars: &[char]) -> Option<(char, usize)> {
    let end = chars.iter().take(12).position(|&c| c == ';')?;
    let name: String = chars.get(1..end)?.iter().collect();
    let decoded = match name.as_str() {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        _ => {
            let number = name.strip_prefix('#')?;
            let value = match number.strip_prefix(['x', 'X']) {
                Some(hex)
                    if (1..=6).contains(&hex.len())
                        && hex.chars().all(|c| c.is_ascii_hexdigit()) =>
                {
                    u32::from_str_radix(hex, 16).ok()?
                }
                None if (1..=7).contains(&number.len())
                    && number.chars().all(|c| c.is_ascii_digit()) =>
                {
                    number.parse().ok()?
                }
                _ => return None,
            };
            char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER)
        }
    };
    Some((decoded, end + 1))
}

/// Where the text of the link or image whose `[` is at `open` ends, at its
/// `]`, and where the link ends, after its `)`. `None` if no inline link
/// starts there.
fn link_end(chars: &[char], open: usize) -> Option<(usize, usize)> {
    let mut depth = 0_usize;
    let mut at = open;
    let close = loop {
        match *chars.get(at)? {
            '\\' => at += 1,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break at;
                }
            }
            _ => {}
        }
        at += 1;
    };
    if chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0_usize;
    let mut at = close + 1;
    loop {
        match *chars.get(at)? {
            '\\' => at += 1,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((close, at + 1));
                }
            }
            _ => {}
        }
        at += 1;
    }
}

/// The anchor that GitHub makes of a heading's text, before a repeated
/// heading's number.
fn slug(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// The anchors that the `<a>` tags of `text` set, with `id` or `name`.
fn named(text: &str) -> Vec<String> {
    // The same length as `text`, so that a place in one is the same in the
    // other.
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("<a") {
        let start = from + at + 2;
        from = start;
        if !lower[start..].starts_with(|c: char| c.is_ascii_whitespace()) {
            continue;
        }
        let Some(length) = lower[start..].find('>') else {
            break;
        };
        found.extend(
            attributes(&text[start..start + length])
                .into_iter()
                .filter(|(name, _)| {
                    name.eq_ignore_ascii_case("id") || name.eq_ignore_ascii_case("name")
                })
                .map(|(_, value)| value.to_owned()),
        );
        from = start + length;
    }
    found
}

/// The attributes of an HTML tag, from after its name: each one's name, and
/// its value, `""` when it has none.
fn attributes(tag: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        let length = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '=' | '/'))
            .unwrap_or(rest.len());
        if length == 0 {
            return found;
        }
        let (name, after) = rest.split_at(length);
        let after = after.trim_start();
        let Some(value) = after.strip_prefix('=') else {
            found.push((name, ""));
            rest = after;
            continue;
        };
        let value = value.trim_start();
        let (value, left) = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => {
                let inside = &value[1..];
                inside.split_once(quote).unwrap_or((inside, ""))
            }
            _ => value.split_at(value.find(char::is_whitespace).unwrap_or(value.len())),
        };
        found.push((name, value));
        rest = left;
    }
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

/// Whether `target` starts with a scheme, as `https:` and `mailto:` do.
fn has_scheme(target: &str) -> bool {
    target.split_once(':').is_some_and(|(scheme, _)| {
        scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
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

/// `text` without the backslashes that escape punctuation.
fn unescaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match chars.peek() {
            Some(next) if c == '\\' && next.is_ascii_punctuation() => {}
            _ => out.push(c),
        }
    }
    out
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
        let markdown: Vec<Markdown> = markdown
            .iter()
            .map(|(path, text)| Markdown {
                path: (*path).to_owned(),
                text: (*text).to_owned(),
            })
            .collect();
        let files = markdown
            .iter()
            .map(|file| file.path.clone())
            .chain(others.iter().map(|path| (*path).to_owned()))
            .collect();
        problems(&markdown, &files)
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
    fn an_image_is_not_checked_but_a_link_around_it_is() {
        let images = "![A diagram](gone.png)\n\n[![A badge](gone.svg)](docs/gone.md)\n";
        let found = one(checked(&[("README.md", images)], &[]));
        assert!(
            found.starts_with("README.md:3: `docs/gone.md` names docs/gone.md"),
            "{found}"
        );
    }

    #[test]
    fn a_link_reference_definition_is_checked() {
        let definitions = "\
See [the guide][guide] and the note.[^1]

[guide]: <docs/gone.md> \"The guide\"
[^1]: A footnote, which is no link.
";
        let found = one(checked(&[("README.md", definitions)], &[]));
        assert!(
            found.starts_with("README.md:3: `docs/gone.md` names docs/gone.md"),
            "{found}"
        );

        // Text after the target that is no title makes the line text, as
        // a citation is: GitHub shows it as it is, and links nothing.
        let citations = "\
See the grant [1] and the guide [2].

[1]: RFC 6749, section 4.4
[2]: docs/gone.md 'The guide'
";
        let found = one(checked(&[("README.md", citations)], &[]));
        assert!(
            found.starts_with("README.md:4: `docs/gone.md` names docs/gone.md"),
            "{found}"
        );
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
        ] {
            assert_eq!(
                anchors(&format!("## {heading}\n")),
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
two lines, which makes none
---------

- A list item, then a rule
---

---
After a rule

## Setup
";
        assert_eq!(
            anchors(guide),
            BTreeSet::from([
                "setup".to_owned(),
                "setup-1".to_owned(),
                "setup-2".to_owned(),
            ])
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
    fn an_a_tag_makes_an_anchor() {
        let tags =
            "<a id=\"custom\"></a>\n\nText <A NAME='old-name'>here</A>.\n\n`<a id=\"in-code\">`\n";
        assert_eq!(
            anchors(tags),
            BTreeSet::from(["custom".to_owned(), "old-name".to_owned()])
        );
    }

    #[test]
    fn the_check_reads_the_files_git_tracks_and_the_new_ones_it_does_not_ignore() {
        let fixture = crate::Fixture::new();
        fixture.write(".gitignore", "/target\n/SCRATCH.md\n");
        fixture.write(
            "README.md",
            "# Read me\n\n[The guide](docs/guide.md#guide)\n",
        );
        fixture.write("docs/guide.md", "# Guide\n\n[Notes](../SCRATCH.md)\n");
        fixture.write("docs/new.md", "[Gone](gone.md)\n");
        fixture.write("SCRATCH.md", "Notes, never committed: [gone](gone.md)\n");
        fixture.write("target/debug/build.md", "[Gone](gone.md)\n");

        // Without git, every file of the working tree but the build's.
        let walked = check(&fixture.0);
        assert_eq!(walked.len(), 2, "{walked:#?}");
        assert!(walked[0].starts_with("SCRATCH.md:1: `gone.md` names gone.md"));
        assert!(walked[1].starts_with("docs/new.md:1: `gone.md` names docs/gone.md"));

        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(&fixture.0)
                .output()
                .expect("git runs");
            assert!(output.status.success(), "git {args:?}: {output:?}");
        };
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
    fn a_workspace_in_a_folder_of_its_repository_links_to_the_rest_of_it() {
        let fixture = crate::Fixture::new();
        fixture.write("README.md", "# Monorepo\n");
        fixture.write("web/README.md", "# Web\n\n[The API](../api/README.md)\n");
        fixture.write(
            "api/README.md",
            "# API\n\n[The web](../web/README.md#web), [from the top](/web/README.md) and \
             [gone](../gone.md)\n",
        );
        let output = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&fixture.0)
            .output()
            .expect("git runs");
        assert!(output.status.success(), "{output:?}");

        // As GitHub reads them: from the repository's root, and only the
        // workspace's own files.
        let found = check(&fixture.0.join("api"));
        assert_eq!(found.len(), 1, "{found:#?}");
        assert!(
            found[0].starts_with(
                "api/README.md:3: `../gone.md` names gone.md, which is not in the repository"
            ),
            "{found:#?}"
        );
    }
}
