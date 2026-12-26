//! The workflows name each action, reusable workflow and image that they
//! run by its content, so that nobody who can push to another repository
//! can change what a job runs with its token
//! ([ADR 0030](../../docs/adr/0030-pin-scan-and-sign-the-image.md),
//! [ADR 0075](../../docs/adr/0075-check-that-workflows-pin-what-they-run.md)).
//!
//! The check reads each `.yml` and `.yaml` file of `.github/workflows/`, a
//! link as what it leads to, and reports any other entry of such a name but
//! a folder, such as a named pipe, without opening it. It passes a job's or
//! a step's `uses:` only when it names:
//!
//! - a path in this repository, `./…` or `$/…`. A reusable workflow there
//!   runs as the caller's commit holds it, and a step's action as the job's
//!   workspace holds it, which a job that checks out another commit or
//!   repository there changes: the repository has no such action, and the
//!   check leaves one to review;
//! - an action or a reusable workflow of another repository by a full
//!   commit, `owner/repo@<commit>` or `owner/repo/path@<commit>`, in 40
//!   lowercase hexadecimal characters;
//! - an image by its digest, `docker://<image>@sha256:<digest>`, in 64.
//!
//! Such a reference to another repository or an image holds ASCII alone, as
//! the names of repositories and images, commits and digests do. Past the
//! refusal of blanks below, one with another character that is not ASCII
//! runs nothing that is not pinned: it names no repository or image, or
//! names a path at a pinned commit, or fails the test of a commit or a
//! digest. But a reviewer could take a letter that looks like another, or
//! one that cannot be seen, for what it is not.
//!
//! xtask has no YAML library, so the check reads the workflows line by line, as
//! far as it must to find each job and each step: the `jobs:` mapping, each
//! job, its `steps:` and each step, in block style, one key a line. It breaks
//! lines at a line feed, which may follow a carriage return, and refuses a file
//! that holds any other line break of YAML: a carriage return that no line feed
//! follows, or U+0085, U+2028 or U+2029, which YAML 1.1 reads as line breaks.
//! It refuses as well a file with a line that holds white space other than
//! spaces and tabs, such as a no-break space, which Rust's `trim` takes for a
//! blank and YAML reads as part of a name or a value; a control character
//! other than a tab, such as a NUL, which YamlDotNet 16.3.0 skips where a
//! token may start and takes for the end of a comment, and other YAML readers
//! refuse; or a byte order mark after the file's start, which some skip at
//! the start of a line ([ADR 0158](../../docs/adr/0158-refuse-a-blank-that-yaml-reads-otherwise-in-the-pin-check.md)).
//! It skips the value of every other key, the lines below it that are indented
//! further, so the text of a block scalar, such as a `run: |` script, and a key
//! called `uses` in a step's `with:`, are never taken for a reference. Some
//! YAML readers, libyaml's family among them, read the lines of a value in flow
//! style, `[…]` or `{…}`, or in quotes, at any indentation, so the check
//! refuses a line that goes on such a value and is not indented further than
//! its key, and a line where YAML readers differ on what such a value holds, as
//! they differ on whether a plain scalar in flow style ends at a `:` or a `?`.
//! Where a job or a step may be, it refuses what it does not read, such as flow
//! style, `- {uses: …}`, rather than guess. A job or a step written as an
//! alias, `*name`, passes when the node that the last `&name` before it marks
//! is one that the check read, and holds no `uses:`. The lines of a block
//! scalar, such as a `run: |` script or a value in a step's `env:`, hold no
//! anchor. On the line of a key that the check reads, an anchor is only where
//! YAML reads one, in a node's properties before the key or the value, unless
//! the line may hold more than a key and a scalar, as flow style outside quotes
//! may. On that line then, and on every other line, any `&name` where a node
//! may start is taken for one, right after a colon too, as in `{"a":&name …}`,
//! and so is any that a YAML reader reads in a value in flow style, so that an
//! alias that may reuse what the check does not read is refused.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
};

/// Where GitHub reads the workflows from, relative to the root: the files
/// in it, and none in the folders below it.
pub const WORKFLOWS: &str = ".github/workflows";

/// Checks each workflow under `root`. Returns one message per problem; each
/// names the file and the line, and says how to fix it.
///
/// It reads the working tree, as `cargo test` does. A repository without
/// the folder has no workflow to check.
pub fn check(root: &Path) -> Vec<String> {
    let dir = root.join(WORKFLOWS);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => return vec![could_not_read(&dir, &err)],
    };
    let mut found = Vec::new();
    let mut named = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => named.push((entry.file_name(), entry.file_type())),
            Err(err) => found.push(could_not_read(&dir, &err)),
        }
    }
    named.sort_by(|(one, _), (other, _)| one.cmp(other));
    for (name, kind) in named {
        let shown = name.to_string_lossy();
        if !is_workflow(&shown) {
            continue;
        }
        let path = dir.join(&name);
        // What the entry is, before it is opened: a link, what it leads to.
        let link = kind.as_ref().is_ok_and(fs::FileType::is_symlink);
        let kind = match kind {
            Ok(_) if link => fs::metadata(&path).map(|target| target.file_type()),
            kind => kind,
        };
        match kind {
            // A folder is no workflow, whatever its name.
            Ok(kind) if kind.is_dir() => {}
            Ok(kind) if kind.is_file() => match fs::read_to_string(&path) {
                Ok(text) => found.extend(problems(&format!("{WORKFLOWS}/{shown}"), &text)),
                Err(err) => found.push(could_not_read(&path, &err)),
            },
            Ok(_) => found.push(not_a_file(&shown, link)),
            Err(err) => found.push(could_not_read(&path, &err)),
        }
    }
    found
}

/// Whether GitHub reads the file called `name` as a workflow.
pub(crate) fn is_workflow(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.ends_with(".yml") || name.ends_with(".yaml")
}

fn could_not_read(path: &Path, err: &io::Error) -> String {
    format!(
        "Could not read {}: {err}. Make it readable, or remove it.",
        path.display()
    )
}

/// What to say of the entry of the folder called `name`, with a workflow's
/// name, that is neither a file nor a folder, or a `link` to such a thing,
/// which a commit can hold. Opening a named pipe waits until something
/// opens it to write, so the check never opens one.
fn not_a_file(name: &str, link: bool) -> String {
    let what = if link {
        "a link to something that is neither a file nor a folder, such as a named pipe or a \
         device"
    } else {
        "neither a file nor a folder, but something such as a named pipe or a device, which no \
         commit can hold"
    };
    format!(
        "{WORKFLOWS}/{name} is {what}, so it is no workflow. The check does not open it, since \
         reading it may wait for ever: remove it, or move it out of {WORKFLOWS}."
    )
}

/// What is wrong with the workflow at `path`, relative to the root, whose
/// text is `text`: each `uses:` that is not pinned, and each place where a
/// job or a step may be that the check does not read.
pub fn problems(path: &str, text: &str) -> Vec<String> {
    // A byte order mark may start the file.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // Where the check would not break the lines where YAML does, would take
    // for a blank what YAML reads as part of a name or a value, or would
    // read as a key or a step a line that YAML reads as part of a value, it
    // reports only that: what it would find past it could be wrong.
    let mut found = line_breaks(text);
    let raw: Vec<&str> = text.lines().collect();
    for (number, problem) in blanks(&raw) {
        if found.iter().all(|&(line, _)| line != number) {
            found.push((number, problem));
        }
    }
    let mut flowing = Vec::new();
    let mut scalars = HashSet::new();
    if found.is_empty() {
        found = flow_values(&raw, &mut flowing, &mut scalars);
    }
    if found.is_empty() {
        let mut reader = Reader {
            lines: significant(&raw),
            at: 0,
            problems: Vec::new(),
            anchors: Vec::new(),
            aliases: Vec::new(),
            known: HashMap::new(),
            scalars,
            flowing,
        };
        reader.workflow();
        reader.check_aliases(&raw);
        found = reader.problems;
    }
    // In the order of their lines, whichever part of the check found them.
    found.sort_by_key(|&(number, _)| number);
    found
        .into_iter()
        .map(|(number, problem)| format!("{path}:{number}: {problem}"))
        .collect()
}

/// Each line of `text` that holds a line break other than a line feed, with
/// what to say of it. The check breaks lines only at a line feed, which may
/// follow a carriage return, and counts them so. YAML also breaks a line at
/// a carriage return that no line feed follows, and YAML 1.1, as libyaml
/// reads it, at U+0085, U+2028 and U+2029: the check would read as one line
/// what YAML reads as two.
fn line_breaks(text: &str) -> Vec<(usize, String)> {
    let mut found: Vec<(usize, String)> = Vec::new();
    let mut number = 1;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let (what, reader) = match character {
            '\n' => {
                number += 1;
                continue;
            }
            '\r' if characters.peek() != Some(&'\n') => {
                ("a carriage return that no line feed follows", "YAML")
            }
            '\u{85}' => ("U+0085, the next line character", "YAML 1.1"),
            '\u{2028}' => ("U+2028, the line separator", "YAML 1.1"),
            '\u{2029}' => ("U+2029, the paragraph separator", "YAML 1.1"),
            _ => continue,
        };
        if found.last().is_none_or(|&(line, _)| line != number) {
            found.push((
                number,
                format!(
                    "the check cannot read this line: it holds {what}, which {reader} reads as a \
                     line break, though the check breaks lines only at a line feed. End each line \
                     with `\\n` or `\\r\\n`, and write no other line break (ADR 0075)."
                ),
            ));
        }
    }
    found
}

/// Each line of `raw` that holds a character which YAML readers may read
/// otherwise than the check does, with what to say of it. The check reads a
/// line with Rust's `trim`, which takes all of Unicode's white space for
/// blanks. YAML takes only spaces and tabs: it reads a no-break space as
/// part of a name or a value, so that a `uses:` whose full commit one
/// follows names a tag or a branch of that name. Some YAML readers skip a
/// byte order mark at the start of any line, and YamlDotNet 16.3.0 skips a
/// NUL where a token may start and takes one for the end of a comment, where
/// the check reads either as part of the line; others refuse a control
/// character other than a tab.
fn blanks(raw: &[&str]) -> Vec<(usize, String)> {
    raw.iter()
        .enumerate()
        .filter_map(|(at, line)| {
            let character = misread_character(line)?;
            Some((
                at + 1,
                format!(
                    "the check cannot read this line: it holds U+{code:04X}, which YAML readers \
                     may read otherwise than the check: white space other than a space or a \
                     tab, which YAML reads as part of a name or a value, a control character \
                     other than a tab, which some skip or refuse, or a byte order mark after the \
                     start of the file, which some skip. Take it out, or write a space, a tab or \
                     a line feed in its place, so that a `uses:` names its full commit or digest \
                     alone (ADR 0158).",
                    code = u32::from(character),
                ),
            ))
        })
        .collect()
}

/// The first character of `line` that YAML readers may read otherwise than
/// the checks of the workflows do: white space other than a space or a tab,
/// which Rust's `trim` and `is_whitespace` take for a blank, and YAML reads
/// as part of a name or a value, or as a line break, or refuses; a control
/// character other than a tab, such as a NUL, which YamlDotNet 16.3.0 skips
/// where a token may start and takes for the end of a comment, and other
/// YAML readers refuse; or a byte order mark, which some YAML readers skip at
/// the start of a line. The mark that may start a file is no line's.
pub(crate) fn misread_character(line: &str) -> Option<char> {
    line.chars().find(|&character| {
        ((character.is_whitespace() || character.is_control()) && !matches!(character, ' ' | '\t'))
            || character == '\u{feff}'
    })
}

/// Each line that goes on a value in flow style, `[…]` or `{…}`, or in
/// quotes, from a line above, and is not indented further than the value's
/// key there, or, where no key holds the value, than the `-`, `?` or `:`
/// before it, or that line; or, where YAML readers differ on what such a
/// value holds on a line, that line. Some YAML readers, libyaml's family
/// among them, read such a value's lines at any indentation, where the
/// check reads the lines below a key that are indented further as its
/// value, and the others as keys and items. Each line indented further than
/// the key is one that the check skips with it.
///
/// It reads each line as far as it must to find where such a value starts
/// and ends: in block style, after a key, `- `, `? `, `: ` and a node's
/// properties. The lines of a block scalar are text, and so are those of a
/// plain scalar that go on: those indented further than its key or its item.
/// It adds to `anchors` each anchor that a YAML reader reads in a value in
/// flow style: the number of its line, and its name. It adds to `scalars`
/// the number of each line of a block scalar, whichever key or item holds it.
fn flow_values<'a>(
    raw: &[&'a str],
    anchors: &mut Vec<(usize, &'a str)>,
    scalars: &mut HashSet<usize>,
) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut between = Between::Block;
    for (index, &line) in raw.iter().enumerate() {
        let number = index + 1;
        let bytes = line.as_bytes();
        let indent = bytes.iter().take_while(|&&byte| byte == b' ').count();
        let blank = bytes.iter().all(|&byte| is_blank(byte));
        // Where each anchor's name starts and ends on the line.
        let mut marks = Vec::new();
        let read = 'line: {
            let from = match &mut between {
                Between::Plain(column) if blank || indent > *column => break 'line Ok(()),
                Between::Scalar(scalar) => {
                    if scalar.holds(indent, blank) {
                        scalars.insert(number);
                        break 'line Ok(());
                    }
                    0
                }
                Between::Flow(flow) => {
                    if !blank && indent <= flow.column && !flow.refused {
                        flow.refused = true;
                        found.push((number, flow.problem()));
                    }
                    match flow.read(bytes, 0, &mut marks) {
                        Ok(Some(end)) => end,
                        Ok(None) => break 'line Ok(()),
                        Err(problem) => break 'line Err(problem),
                    }
                }
                _ if blank => break 'line Ok(()),
                _ => 0,
            };
            block_line(line, number, indent, from, &mut marks).map(|next| between = next)
        };
        anchors.extend(
            marks
                .into_iter()
                .map(|(start, end)| (number, &line[start..end])),
        );
        if let Err(problem) = read {
            found.push((number, problem));
            return found;
        }
    }
    found
}

/// What YAML reads on the lines that follow a line, as far as
/// `flow_values` needs it.
enum Between {
    /// A node or a key, in block style.
    Block,
    /// More of a plain scalar, or what follows a `|` or `>` that starts no
    /// block scalar that the check reads (`Scalar::new`), on the lines
    /// indented further than this column, and blank lines.
    Plain(usize),
    /// The lines of a block scalar.
    Scalar(Scalar),
    /// More of a value in flow style or in quotes.
    Flow(Flow),
}

/// A block scalar, whose lines are text, whatever they hold.
struct Scalar {
    /// How far, at least, a line of its text is indented.
    indent: usize,
    /// Whether the text's own indentation is known: its header says it, or
    /// else the first of its lines that is not blank.
    known: bool,
}

impl Scalar {
    /// The block scalar that `header` starts, if it is the header of one,
    /// whose lines are indented further than `column`: that of its key, or
    /// of the `-`, `?` or `:` before it, or, where the header is `alone` on
    /// its line, that of the header. An indicator there counts from a key
    /// above, which is not known here, so such a scalar is not read.
    fn new(header: &str, column: usize, alone: bool) -> Option<Self> {
        let indicator = header.bytes().find(u8::is_ascii_digit);
        let read = is_block_header(header) && !(alone && indicator.is_some());
        read.then(|| Self {
            indent: column + indicator.map_or(1, |digit| usize::from(digit - b'0')),
            known: indicator.is_some(),
        })
    }

    /// Whether the next line, indented by `indent`, is one of the scalar's:
    /// `blank`, or indented at least as far as its text. YAML ends the text
    /// at a line that is neither, even one indented further than the key,
    /// and reads only a comment there. It refuses a blank line before the
    /// text that is indented further than it.
    fn holds(&mut self, indent: usize, blank: bool) -> bool {
        let holds = blank || indent >= self.indent;
        if holds && !self.known {
            self.indent = self.indent.max(indent);
            self.known = !blank;
        }
        holds
    }
}

/// Reads `line`, indented by `indent` and numbered `number`, from the byte
/// `at`, where YAML reads block style, and says what YAML reads on the lines
/// that follow; or, where YAML readers differ on what a value in flow style
/// on it holds, what to say of it. Adds to `marks` where the name of each
/// anchor that a YAML reader reads in such a value starts and ends.
fn block_line(
    line: &str,
    number: usize,
    indent: usize,
    mut at: usize,
    marks: &mut Vec<(usize, usize)>,
) -> Result<Between, String> {
    let bytes = line.as_bytes();
    // The column that a block or a plain scalar's lines are indented
    // further than, and that of the key that holds the value, if any.
    let mut parent = indent;
    let mut key = None;
    loop {
        // The start or the end of a document.
        if at == 0
            && (bytes.starts_with(b"---") || bytes.starts_with(b"..."))
            && bytes.get(3).is_none_or(|&b| is_blank(b))
        {
            at = 3;
        }
        at = skip_blanks(bytes, at);
        let Some(&first) = bytes.get(at) else {
            return Ok(Between::Block);
        };
        // An item, an explicit key or its value.
        if matches!(first, b'-' | b'?' | b':') && bytes.get(at + 1).is_none_or(|&b| is_blank(b)) {
            parent = at;
            at += 1;
            continue;
        }
        let start = at;
        // A node's properties: its anchor and its tag.
        while matches!(bytes.get(at), Some(b'&' | b'!')) {
            at = skip_blanks(bytes, token_end(bytes, at));
        }
        let end = match bytes.get(at) {
            None | Some(b'#') => return Ok(Between::Block),
            Some(b'|' | b'>') => {
                let header = uncommented(&line[at..]).trim_end();
                return Ok(Scalar::new(header, parent, start == indent)
                    .map_or(Between::Plain(parent), Between::Scalar));
            }
            Some(b'*') => token_end(bytes, at),
            Some(&opening @ (b'"' | b'\'' | b'[' | b'{')) => {
                let holder = match key {
                    Some(_) => "its key there".to_owned(),
                    None if parent == indent => format!("line {number}"),
                    None => format!("the `{}` before it there", char::from(bytes[parent])),
                };
                let mut flow = Flow {
                    line: number,
                    column: parent,
                    holder,
                    collection: matches!(opening, b'[' | b'{'),
                    readings: [
                        Reading::default(),
                        Reading {
                            loose: true,
                            ..Reading::default()
                        },
                    ],
                    refused: false,
                };
                match flow.read(bytes, at, marks)? {
                    Some(end) => end,
                    None => return Ok(Between::Flow(flow)),
                }
            }
            // A plain scalar: a key, if `: ` follows it on its line.
            Some(_) => {
                let mut end = at;
                loop {
                    match bytes.get(end) {
                        None => return Ok(Between::Plain(parent)),
                        Some(b':') if bytes.get(end + 1).is_none_or(|&b| is_blank(b)) => break end,
                        Some(b'#') if is_blank(bytes[end - 1]) => return Ok(Between::Block),
                        Some(_) => end += 1,
                    }
                }
            }
        };
        // After a node, the colon of a key, or nothing that the check needs.
        let after = skip_blanks(bytes, end);
        if bytes.get(after) != Some(&b':') || !bytes.get(after + 1).is_none_or(|&b| is_blank(b)) {
            return Ok(Between::Block);
        }
        key = Some(start);
        parent = start;
        at = after + 1;
    }
}

/// A value in flow style, `[…]` or `{…}`, or in quotes, that goes on over
/// lines.
struct Flow {
    /// The line where it starts.
    line: usize,
    /// The column that each line it goes on to is indented further than:
    /// that of its key, or else of the `-`, `?` or `:` before it, or else
    /// its first line's indentation.
    column: usize,
    /// What is at that column, as the message says it.
    holder: String,
    /// Whether it is in flow style, rather than a scalar in quotes.
    collection: bool,
    /// It read twice: ending a plain scalar in flow style at a `:` or a `?`
    /// only where YAML 1.2 says, and at any. A YAML reader ends one where
    /// YAML 1.2 says, or at some of the others, or refuses the workflow
    /// there: PyYAML ends one at any `?`, and earlier versions of libyaml
    /// and PyYAML refuse a `:` that no white space follows. Where the two
    /// readings agree on where each scalar in quotes and each comment
    /// starts, and where the value ends, so does each reader that reads it.
    readings: [Reading; 2],
    /// Whether a line it goes on to was refused.
    refused: bool,
}

impl Flow {
    /// Reads `bytes`, a line, from `at`: where the value ends on it, if it
    /// does, after adding to `marks` where the name of each anchor that a
    /// YAML reader reads on it starts and ends; or, where YAML readers differ
    /// on where on the line a scalar in quotes or a comment starts, or the
    /// value ends, what to say of it.
    fn read(
        &mut self,
        bytes: &[u8],
        at: usize,
        marks: &mut Vec<(usize, usize)>,
    ) -> Result<Option<usize>, String> {
        let [strict, loose] = &mut self.readings;
        let end = strict.read(bytes, at);
        if loose.read(bytes, at) == end && strict.starts == loose.starts {
            marks.extend(strict.anchors.iter().chain(&loose.anchors));
            return Ok(end);
        }
        Err(format!(
            "the check cannot read this line: YAML readers differ on what it holds of the value \
             in flow style, in braces or brackets, that starts on line {}, as some read a `:` or \
             a `?` in a plain scalar there as part of it, and others end the scalar there, or \
             refuse it. Write each such scalar of that value in quotes (ADR 0075).",
            self.line
        ))
    }

    /// What to say of a line that the value goes on to, which is not
    /// indented further than `column`.
    fn problem(&self) -> String {
        let start = self.line;
        let what = if self.collection {
            "a value in flow style, in braces or brackets,"
        } else {
            "a value in quotes,"
        };
        let holder = &self.holder;
        format!(
            "the check cannot read this line: it is part of {what} that starts on line {start}, \
             and some YAML readers, libyaml's family among them, read such a value's lines at \
             any indentation, though the check reads each line by its indentation. Write the \
             value on one line, or indent each of its lines below line {start} further than \
             {holder} (ADR 0075)."
        )
    }
}

/// How far a reading of a value in flow style, or in quotes, has got.
#[derive(Default)]
struct Reading {
    /// Whether a plain scalar in flow style ends at any `:` or `?`, which
    /// then starts a key or a value, rather than only where YAML 1.2 says:
    /// at a `:` that white space or a flow indicator follows. Where a node
    /// may start, YAML 1.2 reads `:` and `?` as such only when they are not
    /// the first character of a plain scalar: when white space or a flow
    /// indicator follows them, or, for a `:`, a node in quotes or brackets
    /// comes before it.
    loose: bool,
    /// The brackets open, `[` and `{`.
    brackets: Vec<u8>,
    /// The quote open, `"` or `'`.
    quote: Option<u8>,
    /// Whether a plain scalar goes on.
    plain: bool,
    /// Whether the last node was in quotes or brackets, after which, as
    /// JSON writes it, a colon may come right before the value.
    json: bool,
    /// Where, on the line it read last, each scalar in quotes and each
    /// comment starts.
    starts: Vec<usize>,
    /// Where, on the line it read last, the name of each anchor starts and
    /// ends.
    anchors: Vec<(usize, usize)>,
}

impl Reading {
    /// Reads `bytes`, a line, from `at`, and returns where the value ends,
    /// if it does on this line.
    fn read(&mut self, bytes: &[u8], mut at: usize) -> Option<usize> {
        self.starts.clear();
        self.anchors.clear();
        while let Some(&byte) = bytes.get(at) {
            at += 1;
            let next = bytes.get(at).copied();
            if let Some(quote) = self.quote {
                if byte == b'\\' && quote == b'"' {
                    // An escape.
                    at += 1;
                } else if byte == quote && quote == b'\'' && next == Some(b'\'') {
                    // `''` is a quote, in single quotes.
                    at += 1;
                } else if byte == quote {
                    self.quote = None;
                    self.json = true;
                    if self.brackets.is_empty() {
                        return Some(at);
                    }
                }
                continue;
            }
            // Where a value may start, `:` and `?` are indicators unless a
            // character of a plain scalar follows them.
            let indicates = next.is_none_or(|next| is_blank(next) || is_flow_indicator(next));
            if self.plain {
                let ends = match byte {
                    b':' => self.loose || indicates,
                    b'?' => self.loose,
                    b'#' => at == 1 || is_blank(bytes[at - 2]),
                    _ => is_flow_indicator(byte),
                };
                if !ends {
                    continue;
                }
                self.plain = false;
            }
            let json = std::mem::take(&mut self.json);
            match byte {
                b' ' | b'\t' => self.json = json,
                // A comment, which libyaml reads after any token.
                b'#' => {
                    self.starts.push(at - 1);
                    return None;
                }
                b'[' | b'{' => self.brackets.push(byte),
                b']' | b'}' => {
                    self.brackets.pop();
                    self.json = true;
                    if self.brackets.is_empty() {
                        return Some(at);
                    }
                }
                b'"' | b'\'' => {
                    self.quote = Some(byte);
                    self.starts.push(at - 1);
                }
                b':' if self.loose || indicates || json => {}
                b'?' if self.loose || indicates => {}
                b',' => {}
                // An anchor, a tag or an alias, up to white space or a flow
                // indicator.
                b'&' | b'!' | b'*' => {
                    let name = at;
                    while bytes
                        .get(at)
                        .is_some_and(|&b| !is_blank(b) && !is_flow_indicator(b))
                    {
                        at += 1;
                    }
                    if byte == b'&' && at > name {
                        self.anchors.push((name, at));
                    }
                }
                _ => self.plain = true,
            }
        }
        // A comment, or the end of the line, ends no quote, bracket or plain
        // scalar in flow style.
        None
    }
}

fn is_blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn is_flow_indicator(byte: u8) -> bool {
    matches!(byte, b',' | b'[' | b']' | b'{' | b'}')
}

/// Where the blanks that `bytes` holds from `at` end.
fn skip_blanks(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(|&byte| is_blank(byte)) {
        at += 1;
    }
    at
}

/// Where the token that starts at `at` in `bytes`, in block style, ends: at
/// white space, or the end of the line.
fn token_end(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(|&byte| !is_blank(byte)) {
        at += 1;
    }
    at
}

/// A line that holds more than a comment.
#[derive(Debug, Clone, Copy)]
struct Line<'a> {
    /// Its number in the file, from 1.
    number: usize,
    /// How many spaces it starts with.
    indent: usize,
    /// What follows them, without its comment or the white space at its end.
    text: &'a str,
}

/// The lines of `raw` that hold more than white space and a comment. YAML
/// gives the others no meaning, but in a block scalar, whose lines the
/// check skips anyway, with the key that they belong to.
fn significant<'a>(raw: &[&'a str]) -> Vec<Line<'a>> {
    raw.iter()
        .enumerate()
        .filter_map(|(at, line)| {
            let unindented = line.trim_start_matches(' ');
            let text = uncommented(unindented).trim_end();
            (!text.is_empty()).then_some(Line {
                number: at + 1,
                indent: line.len() - unindented.len(),
                text,
            })
        })
        .collect()
}

/// Where a node is, as far as the check reads a workflow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The workflow itself: a mapping of keys such as `on:` and `jobs:`.
    Workflow,
    /// The value of `jobs:`: the jobs, by their IDs.
    Jobs,
    /// A job.
    Job,
    /// The value of a job's `steps:`: a list of steps.
    Steps,
    /// A step.
    Step,
}

impl Place {
    /// What the node is, in the messages.
    fn what(self) -> &'static str {
        match self {
            Self::Workflow => "workflow",
            Self::Jobs => "mapping of jobs",
            Self::Job => "job",
            Self::Steps => "list of steps",
            Self::Step => "step",
        }
    }
}

/// What follows a key's colon, or an item's `- `, on its line.
#[derive(Debug, PartialEq, Eq)]
enum Value<'a> {
    /// Nothing, or only an anchor, `&name`, that marks the node on the
    /// lines below.
    Below(Option<&'a str>),
    /// An alias, `*name`: the node that `&name` marks, again.
    Alias(&'a str),
    /// One value, plain or in quotes, as YAML reads it.
    Scalar(String),
    /// What the check does not read there, and why.
    Unread(&'static str),
}

/// Reads one workflow.
struct Reader<'a> {
    lines: Vec<Line<'a>>,
    /// The next line to read.
    at: usize,
    /// What is wrong, and on which line.
    problems: Vec<(usize, String)>,
    /// Each node marked `&name` that the check read where a job or a step
    /// may be: the name, the line, and whether the node holds a `uses:`.
    anchors: Vec<(&'a str, usize, bool)>,
    /// Each alias, `*name`, where a job or a step may be: the name, the
    /// line, and what may be there.
    aliases: Vec<(&'a str, usize, Place)>,
    /// The lines read as a key and its value whose anchors the check knows,
    /// by number, each with their names: those that YAML reads there, in
    /// the properties of the key and of the value (`anchors_on`).
    known: HashMap<usize, Vec<&'a str>>,
    /// The numbers of the lines of each block scalar, such as a `run: |`
    /// script or a value in a step's `env:`: text, whatever they hold
    /// (`flow_values`).
    scalars: HashSet<usize>,
    /// Each anchor that a YAML reader reads in a value in flow style: the
    /// number of its line, and its name (`flow_values`).
    flowing: Vec<(usize, &'a str)>,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<Line<'a>> {
        self.lines.get(self.at).copied()
    }

    /// Reads the workflow, a mapping, after the `---` that may start it.
    fn workflow(&mut self) {
        if self
            .peek()
            .is_some_and(|line| line.indent == 0 && line.text == "---")
        {
            self.at += 1;
        }
        let Some(first) = self.peek() else {
            return;
        };
        self.mapping(first.indent, Place::Workflow);
        if let Some(line) = self.peek() {
            self.unreadable(
                line.number,
                Place::Workflow,
                "the line is less indented than the first key",
            );
        }
    }

    /// Reads the block mapping whose keys start at `column`, from the next
    /// line, which is `place`, and returns whether it holds a `uses:`.
    fn mapping(&mut self, column: usize, place: Place) -> bool {
        let mut holds = false;
        while let Some(line) = self.peek() {
            if line.indent < column {
                break;
            }
            self.at += 1;
            if line.indent > column {
                self.unreadable(
                    line.number,
                    place,
                    "the line is indented further than the keys before it",
                );
                self.skip_below(column);
                continue;
            }
            match split_entry(line.text) {
                Some((key, inline)) => {
                    if key.as_ref().is_ok_and(|key| key != "<<")
                        && let Some(anchors) = anchors_on(line.text)
                    {
                        self.known.insert(line.number, anchors);
                    }
                    holds |= self.entry(key, inline, line.number, column, place);
                }
                None => {
                    self.unreadable(line.number, place, "the line is not a key and its value");
                    self.skip_value(column);
                }
            }
        }
        holds
    }

    /// Reads the value of the key at `column` on line `number`, from what
    /// follows the key on its line, `inline`, and the lines below, in a
    /// mapping that is `place`. Returns whether it holds a `uses:`.
    fn entry(
        &mut self,
        key: Result<String, &'static str>,
        inline: &'a str,
        number: usize,
        column: usize,
        place: Place,
    ) -> bool {
        let key = match key {
            Ok(key) if key == "<<" => {
                Err("a merge key, `<<`, brings in keys that the check does not read")
            }
            key => key,
        };
        let key = match key {
            // In any case: the check then reads more keys, never fewer.
            Ok(key) => key.to_ascii_lowercase(),
            Err(why) => {
                self.unreadable(number, place, why);
                self.skip_value(column);
                return false;
            }
        };
        match (place, key.as_str()) {
            (Place::Workflow, "jobs") => self.collection(inline, number, column, Place::Jobs),
            (Place::Jobs, _) => self.collection(inline, number, column, Place::Job),
            (Place::Job, "steps") => self.collection(inline, number, column, Place::Steps),
            (Place::Job | Place::Step, "uses") => {
                self.reference(inline, number, column);
                true
            }
            _ => {
                self.skip_value(column);
                false
            }
        }
    }

    /// Reads the value of the key at `column` on line `number`, which is
    /// `place`, the jobs, a job or a list of steps: from what follows the
    /// key on its line, `inline`, and the lines below. Returns whether it
    /// holds a `uses:`.
    fn collection(&mut self, inline: &'a str, number: usize, column: usize, place: Place) -> bool {
        match value_of(inline) {
            Value::Below(anchor) => {
                let holds = self.below(column, place);
                if let Some(name) = anchor {
                    self.anchors.push((name, number, holds));
                }
                holds
            }
            Value::Alias(name) => {
                self.aliases.push((name, number, place));
                self.skip_value(column);
                false
            }
            Value::Scalar(_) => {
                self.unreadable(number, place, "it is a single value");
                self.skip_value(column);
                false
            }
            Value::Unread(why) => {
                self.unreadable(number, place, why);
                self.skip_value(column);
                false
            }
        }
    }

    /// Reads the node on the lines below the key at `column`, or the item
    /// there for a step, which is `place`: a list of steps, or else a
    /// mapping. Returns whether it holds a `uses:`.
    fn below(&mut self, column: usize, place: Place) -> bool {
        // A step is a list's item, and its node is indented further. The
        // items of a key's list may start at the key's own column.
        let under_key = place != Place::Step;
        let Some(line) = self.peek() else {
            return false;
        };
        let item = is_item(line.text);
        if line.indent < column || (line.indent == column && !(under_key && item)) {
            // Nothing is below: the value is empty.
            return false;
        }
        let why = match (place, item) {
            (Place::Steps, true) => return self.steps(line.indent),
            (Place::Steps, false) => "it is not a list",
            (_, false) => return self.mapping(line.indent, place),
            (_, true) => "it is not a mapping of keys",
        };
        self.unreadable(line.number, place, why);
        if under_key {
            self.skip_value(column);
        } else {
            self.skip_below(column);
        }
        false
    }

    /// Reads the list of steps whose items start at `column`, and returns
    /// whether it holds a `uses:`.
    fn steps(&mut self, column: usize) -> bool {
        let mut holds = false;
        while let Some(line) = self.peek() {
            if line.indent != column || !is_item(line.text) {
                break;
            }
            holds |= self.step(line, column);
        }
        holds
    }

    /// Reads the step that the item on `line`, at `column`, starts, and
    /// returns whether it holds a `uses:`.
    fn step(&mut self, line: Line<'a>, column: usize) -> bool {
        let content = line.text[1..].trim_start_matches([' ', '\t']);
        let content_column = column + line.text.len() - content.len();
        if split_entry(content).is_some() {
            // The step's first key is on the item's line: read that line
            // again from the key on, as the first of the step's mapping.
            self.lines[self.at] = Line {
                number: line.number,
                indent: content_column,
                text: content,
            };
            return self.mapping(content_column, Place::Step);
        }
        self.at += 1;
        match value_of(content) {
            Value::Below(anchor) => {
                let holds = self.below(column, Place::Step);
                if let Some(name) = anchor {
                    self.anchors.push((name, line.number, holds));
                }
                holds
            }
            Value::Alias(name) => {
                self.aliases.push((name, line.number, Place::Step));
                self.skip_below(column);
                false
            }
            Value::Scalar(_) => {
                self.unreadable(line.number, Place::Step, "it is a single value");
                self.skip_below(column);
                false
            }
            Value::Unread(why) => {
                self.unreadable(line.number, Place::Step, why);
                self.skip_below(column);
                false
            }
        }
    }

    /// Checks what the `uses:` at `column` on line `number` names, from what
    /// follows it on its line, `inline`.
    fn reference(&mut self, inline: &str, number: usize, column: usize) {
        let goes_on = self.peek().is_some_and(|line| line.indent > column);
        self.skip_value(column);
        let why = match value_of(inline) {
            Value::Scalar(reference) if !goes_on => {
                if let Err(problem) = pinned(&reference) {
                    self.problems.push((number, problem));
                }
                return;
            }
            Value::Scalar(_) => "it goes on over the lines below",
            Value::Below(_) => "nothing follows `uses:` on its line",
            Value::Alias(_) => "it is an alias",
            Value::Unread(why) => why,
        };
        self.problems.push((
            number,
            format!(
                "the check cannot read what this `uses:` names: {why}. Write the reference on the \
                 line of `uses:`, plain or in quotes, without an anchor, an alias or a tag (ADR \
                 0075)."
            ),
        ));
    }

    /// Checks each alias where a job or a step may be, once the file is
    /// read. YAML takes the node that the last anchor of the alias's name
    /// before it marks: the alias passes when that node is one the check
    /// read, and holds no `uses:`. Otherwise the job or the step is written
    /// out in full, so that the check reads each `uses:` where it runs.
    fn check_aliases(&mut self, raw: &[&str]) {
        for (name, number, place) in std::mem::take(&mut self.aliases) {
            let what = place.what();
            let marked = (1..number)
                .rev()
                .find(|&line| self.may_mark(raw, line, name));
            let read = marked.and_then(|line| {
                self.anchors
                    .iter()
                    .find(|&&(anchor, at, _)| anchor == name && at == line)
            });
            let problem = match (marked, read) {
                (Some(_), Some(&(_, _, false))) => continue,
                (Some(line), Some(&(_, _, true))) => format!(
                    "this {what}, `*{name}`, reuses `&{name}`, from line {line}, which holds a \
                     `uses:`. The check reads each `uses:` where it is written, not through an \
                     alias: write the {what} out in full, with its `uses:` (ADR 0075)."
                ),
                (Some(line), None) => format!(
                    "the check cannot tell what this {what}, `*{name}`, reuses: `&{name}`, on line \
                     {line}, marks what the check does not read. Write the {what} out in full \
                     (ADR 0075)."
                ),
                (None, _) => format!(
                    "the check cannot tell what this {what}, `*{name}`, reuses: no `&{name}` comes \
                     before it. Write the {what} out in full (ADR 0075)."
                ),
            };
            self.problems.push((number, problem));
        }
    }

    /// Whether line `number` of `raw`, the file's lines, may hold an anchor
    /// called `name`. It does where a YAML reader reads one in a value in
    /// flow style (`flow_values`). The lines of a block scalar hold none. On
    /// a line whose anchors the check knows (`anchors_on`), one may be only
    /// in a node's properties. Any other line may hold one wherever `&` may
    /// start a node (`anchors_in`): the check does not know what YAML reads
    /// there, and the alias is refused unless the anchor is one that the
    /// check read.
    fn may_mark(&self, raw: &[&str], number: usize, name: &str) -> bool {
        if self
            .flowing
            .iter()
            .any(|&(line, anchor)| line == number && anchor == name)
        {
            return true;
        }
        if self.scalars.contains(&number) {
            return false;
        }
        match self.known.get(&number) {
            Some(anchors) => anchors.contains(&name),
            None => raw
                .get(number - 1)
                .is_some_and(|line| anchors_in(uncommented(line)).any(|anchor| anchor == name)),
        }
    }

    fn unreadable(&mut self, number: usize, place: Place, why: &str) {
        let what = place.what();
        self.problems.push((
            number,
            format!(
                "the check cannot read this {what}: {why}. Write the {what} out in full, in block \
                 style, one key a line, so that the check sees each `uses:` in it (ADR 0075)."
            ),
        ));
    }

    /// Moves past the lines indented further than `column`.
    fn skip_below(&mut self, column: usize) {
        while self.peek().is_some_and(|line| line.indent > column) {
            self.at += 1;
        }
    }

    /// Moves past the value of a key at `column`: the lines indented
    /// further, and the items of a list that YAML lets start at the key's
    /// own column.
    fn skip_value(&mut self, column: usize) {
        self.skip_below(column);
        while self
            .peek()
            .is_some_and(|line| line.indent == column && is_item(line.text))
        {
            self.at += 1;
            self.skip_below(column);
        }
    }
}

/// Whether `text` is an item of a block list: `-`, then white space or
/// nothing.
fn is_item(text: &str) -> bool {
    text.starts_with('-') && is_indicator(text)
}

/// Whether the character that `text` starts with, an ASCII one, stands
/// alone: white space or nothing follows it.
fn is_indicator(text: &str) -> bool {
    text.len() == 1 || text[1..].starts_with([' ', '\t'])
}

/// The key of a mapping's entry, if `text` holds one, and what follows the
/// key's colon on its line. The key is as YAML reads it, or the reason the
/// check does not read it.
fn split_entry(text: &str) -> Option<(Result<String, &'static str>, &str)> {
    // An anchor before a key marks the key, not the mapping, and a tag
    // there may change what the key says.
    let mut text = text;
    let mut tagged = false;
    while let Some(rest) = text.strip_prefix(['&', '!']) {
        tagged |= text.starts_with('!');
        text = token(rest).1;
    }
    let (key, rest) = match text.chars().next()? {
        '"' | '\'' => match quoted(text) {
            Some((key, rest)) => (key, rest.trim_start_matches([' ', '\t'])),
            None => {
                return Some((
                    Err(
                        "its key is in quotes that the check does not read: with an escape, or \
                         left open",
                    ),
                    "",
                ));
            }
        },
        '?' if is_indicator(text) => return Some((Err("its key is explicit, after `?`"), "")),
        '*' => return separator(text).map(|_| (Err("its key is an alias"), "")),
        '{' | '[' | '|' | '>' => return None,
        '-' if is_indicator(text) => return None,
        _ => {
            let at = separator(text)?;
            (text[..at].trim().to_owned(), &text[at..])
        }
    };
    let inline = rest
        .strip_prefix(':')
        .filter(|after| after.is_empty() || after.starts_with([' ', '\t']))?
        .trim_start_matches([' ', '\t']);
    if key.is_empty() {
        return None;
    }
    if tagged {
        return Some((Err("its key has a tag, `!`"), inline));
    }
    Some((Ok(key), inline))
}

/// Where the colon that ends a plain key is in `text`: the first one that
/// white space or the end of the line follows.
fn separator(text: &str) -> Option<usize> {
    text.match_indices(':')
        .map(|(at, _)| at)
        .find(|&at| text[at + 1..].is_empty() || text[at + 1..].starts_with([' ', '\t']))
}

/// What `text`, which follows a key's colon or an item's `- `, holds.
fn value_of(text: &str) -> Value<'_> {
    let Some(first) = text.chars().next() else {
        return Value::Below(None);
    };
    match first {
        '&' => match token(&text[1..]) {
            (name, "") if !name.is_empty() => Value::Below(Some(name)),
            _ => Value::Unread("it has an anchor, `&`, before a value on its line"),
        },
        '*' => match token(&text[1..]) {
            (name, "") if !name.is_empty() => Value::Alias(name),
            _ => Value::Unread("it is an alias, `*`, followed by more"),
        },
        '!' => Value::Unread("it has a tag, `!`"),
        '{' | '[' => Value::Unread("it is in flow style, in braces or brackets"),
        '|' | '>' => Value::Unread("it is a block scalar, after `|` or `>`"),
        '"' | '\'' => match quoted(text) {
            Some((value, rest)) if rest.trim().is_empty() => Value::Scalar(value),
            _ => Value::Unread(
                "it is in quotes that the check does not read: with an escape, left open, or \
                 followed by more",
            ),
        },
        '-' | '?' | ':' if is_indicator(text) => {
            Value::Unread("it starts with `-`, `?` or `:` and a space, which YAML reads as more")
        }
        '@' | '`' | '%' | ',' | ']' | '}' => {
            Value::Unread("it starts with a character that YAML reserves")
        }
        _ => Value::Scalar(text.to_owned()),
    }
}

/// The properties that `text` starts with, each anchor, `&name`, and tag,
/// `!tag`, of a node, with the white space after it, and what follows them.
fn properties(text: &str) -> (&str, &str) {
    let mut rest = text;
    while rest.starts_with(['&', '!']) {
        rest = token(rest).1;
    }
    text.split_at(text.len() - rest.len())
}

/// Whether `value`, what follows a key's colon and the value's properties,
/// is a block scalar's header: `|` or `>`, then at most an indentation
/// indicator, a digit from 1 to 9, and a chomping indicator, `+` or `-`, in
/// either order. The scalar's lines follow it, indented further than the
/// key, and YAML reads them as text, whatever they hold.
fn is_block_header(value: &str) -> bool {
    let Some(indicators) = value.strip_prefix(['|', '>']) else {
        return false;
    };
    let digits = indicators
        .chars()
        .filter(|c| matches!(c, '1'..='9'))
        .count();
    let chomps = indicators
        .chars()
        .filter(|c| matches!(c, '+' | '-'))
        .count();
    digits <= 1 && chomps <= 1 && digits + chomps == indicators.chars().count()
}

/// Whether `text` holds a character that YAML may read as flow style:
/// `,`, `[`, `]`, `{`, `}` or `:`.
fn is_flow(text: &str) -> bool {
    text.contains([',', '[', ']', '{', '}', ':'])
}

/// The names of the anchors on a line that the check read as a key and its
/// value, `text`, without its comment: those in the properties of the key
/// and of the value, where YAML reads them, and none in a scalar. `None`
/// when the line may hold more, or the check cannot tell: when its key, or
/// its value out of quotes, holds what YAML may read as flow style, or what
/// follows the value's properties is no scalar that the check reads to its
/// end, such as `- …`, `? …` or an alias with more after it. Some YAML
/// readers take a flow collection to go on over lines at any indentation,
/// so the line may be one of its lines, where a node, and its anchor, may
/// start after a comma.
fn anchors_on(text: &str) -> Option<Vec<&str>> {
    let (before, key) = properties(text);
    let rest = match key.chars().next()? {
        '"' | '\'' => quoted(key)?.1.trim_start_matches([' ', '\t']),
        _ => {
            let (key, rest) = key.split_at(separator(key)?);
            if is_flow(key) {
                return None;
            }
            rest
        }
    };
    let (marks, value) = properties(rest.strip_prefix(':')?.trim_start_matches([' ', '\t']));
    let read = match value.chars().next() {
        None => true,
        Some('|' | '>') => is_block_header(value),
        Some('"' | '\'') => quoted(value).is_some_and(|(_, after)| after.trim().is_empty()),
        // An alias, and nothing after it.
        Some('*') => token(value).1.is_empty(),
        // What no plain scalar starts with, as `value_of` reads it: an item,
        // an explicit key, or a character that YAML reserves.
        Some('-' | '?' | ':') if is_indicator(value) => false,
        Some('@' | '`' | '%') => false,
        Some(_) => !is_flow(value),
    };
    read.then(|| anchors_in(before).chain(anchors_in(marks)).collect())
}

/// The word that `text` starts with, up to white space, and what follows
/// that white space.
fn token(text: &str) -> (&str, &str) {
    let end = text.find([' ', '\t']).unwrap_or(text.len());
    (&text[..end], text[end..].trim_start_matches([' ', '\t']))
}

/// The value of the quoted scalar that `text` starts with, and what follows
/// its closing quote: `None` if it holds an escape, `\` in double quotes,
/// which the check does not decode, or does not close on its line.
fn quoted(text: &str) -> Option<(String, &str)> {
    let mut characters = text.char_indices();
    let (_, quote) = characters.next()?;
    let mut value = String::new();
    while let Some((at, character)) = characters.next() {
        if character == '\\' && quote == '"' {
            return None;
        }
        if character != quote {
            value.push(character);
        } else if quote == '\'' && text[at + 1..].starts_with('\'') {
            // `''` is a quote, in single quotes.
            characters.next();
            value.push('\'');
        } else {
            return Some((value, &text[at + 1..]));
        }
    }
    None
}

/// `line` without its comment: from a `#` at its start, or after white
/// space, that no quotes hold.
pub(crate) fn uncommented(line: &str) -> &str {
    let mut quote = None;
    let mut previous = ' ';
    let mut characters = line.char_indices();
    while let Some((at, character)) = characters.next() {
        match quote {
            // `\"` holds a quote in double quotes, and `''` in single ones.
            Some('"') if character == '\\' => {
                characters.next();
            }
            Some('\'') if character == '\'' && line[at + 1..].starts_with('\'') => {
                characters.next();
            }
            Some(open) if character == open => quote = None,
            Some(_) => {}
            None if character == '#' && previous.is_whitespace() => return &line[..at],
            // A quote opens a string only where a value starts.
            None if matches!(character, '"' | '\'')
                && (previous.is_whitespace() || matches!(previous, '[' | '{' | ',')) =>
            {
                quote = Some(character);
            }
            None => {}
        }
        previous = character;
    }
    line
}

/// The names of the anchors, `&name`, that `line` may hold: after each `&`
/// at the line's start, or after white space, `[`, `{`, `,` or `:`, where a
/// node may start.
fn anchors_in(line: &str) -> impl Iterator<Item = &str> {
    line.match_indices('&').filter_map(move |(at, _)| {
        // In flow style, a value may follow a colon with no space between
        // them, after a key in quotes, as JSON writes it: `{"a":&name …}`.
        let starts_a_word = line[..at]
            .chars()
            .next_back()
            .is_none_or(|before| before.is_whitespace() || matches!(before, '[' | '{' | ',' | ':'));
        let name = &line[at + 1..];
        let end = name
            .find(|after: char| {
                after.is_whitespace() || matches!(after, ',' | '[' | ']' | '{' | '}')
            })
            .unwrap_or(name.len());
        (starts_a_word && end > 0).then(|| &name[..end])
    })
}

/// Whether `reference`, what a `uses:` names, is pinned; if not, what to
/// say, after the file and the line.
fn pinned(reference: &str) -> Result<(), String> {
    // A path here. A reusable workflow there runs as the caller's commit
    // holds it, and a step's action as the job's workspace holds it, which
    // a job that checks out another commit or repository there changes. No
    // workflow here names such an action: the issue that adds the first
    // decides whether the check refuses one (ADR 0075).
    if reference.starts_with("./") || reference.starts_with("$/") {
        return Ok(());
    }
    // The names of repositories and images, commits and digests are ASCII.
    // A reference with a character that is not ASCII runs nothing that is
    // not pinned: it names no repository or image, or names a path at a
    // pinned commit, or fails the test of a commit or a digest below. But a
    // reviewer could take a letter that looks like another, or one that
    // cannot be seen, for what it is not (ADR 0158).
    if let Some(character) = reference.chars().find(|character| !character.is_ascii()) {
        return Err(format!(
            "`uses: {reference}` holds U+{code:04X}, which is not ASCII, though the names of \
             repositories and images, commits and digests are: it may be a letter that looks \
             like another, or one that cannot be seen. Write the reference in ASCII alone, with \
             the full commit or digest alone after its `@` (ADR 0158).",
            code = u32::from(character),
        ));
    }
    if let Some(image) = reference.strip_prefix("docker://") {
        return match image.split_once('@') {
            Some((name, digest)) if !name.is_empty() => {
                if is_digest(digest) {
                    Ok(())
                } else {
                    Err(format!(
                        "`uses: {reference}` names an image by `{digest}`, which is not its full \
                         digest, `sha256:` and 64 lowercase hexadecimal characters. Name it by \
                         its digest, as `uses: docker://{name}@sha256:<digest>`: `docker buildx \
                         imagetools inspect {name}` prints it (ADR 0030)."
                    ))
                }
            }
            _ => Err(format!(
                "`uses: {reference}` names an image by its tag, or its name alone, which whoever \
                 can push to its repository can point at another image, and the job runs that \
                 image. Name it by its digest too, as `uses: {reference}@sha256:<digest>`: \
                 `docker buildx imagetools inspect {image}` prints the digest (ADR 0030)."
            )),
        };
    }
    let Some((name, version)) = reference
        .split_once('@')
        .filter(|(name, version)| is_repository(name) && !version.contains('@'))
    else {
        return Err(format!(
            "`uses: {reference}` names nothing that the check reads. It passes a path in this \
             repository, `./path` or `$/path`; an action or a reusable workflow by a full \
             commit, `owner/repo@<commit>` or `owner/repo/path@<commit>`, with its version in a \
             comment; and an image by its digest, `docker://<image>@sha256:<digest>` (ADR 0030)."
        ));
    };
    if is_hex(version, 40) {
        return Ok(());
    }
    let kind = if name.contains("/.github/workflows/") {
        "a reusable workflow"
    } else {
        "an action"
    };
    let repository = name.split('/').take(2).collect::<Vec<_>>().join("/");
    let unpinned = format!(
        "`uses: {reference}` names {kind} by `{version}`, a tag, a branch or a short commit, \
         which whoever can push to {repository} can point at other code, and the job runs that \
         code with its token."
    );
    if name.eq_ignore_ascii_case("dtolnay/rust-toolchain") {
        // The head of another of its branches is a commit that git may
        // collect once the branch moves on. A commit of master stays, and
        // needs the toolchain as an input.
        let toolchain = toolchain(version);
        return Err(format!(
            "{unpinned} The action has no versions, only branches: name it by a full commit of \
             its master branch, with `# master` beside it, and give it the toolchain as its \
             `toolchain` input, which master needs, as the minimum-version job of \
             `pull-request.yml` does: `uses: {name}@<commit> # master`, with `toolchain: \
             {toolchain}` under `with:`. Name the commit that the other jobs name, which \
             Dependabot moves with them, or master's newest: `gh api \
             repos/{name}/commits/master --jq .sha` prints it (ADR 0073)."
        ));
    }
    Err(format!(
        "{unpinned} Name it by its full commit, 40 lowercase hexadecimal characters, with the \
         version in a comment, as `uses: {name}@<commit> # {version}`: `gh api \
         repos/{repository}/commits/{version} --jq .sha` prints the commit (ADR 0030)."
    ))
}

/// The toolchain that a step which named `dtolnay/rust-toolchain` by
/// `version` gives the action as its input once it names a commit of
/// master. Each other branch installs the toolchain that it is named after,
/// such as `stable` or `1.94.1`. For master, or what may be a commit, the
/// step says which.
fn toolchain(version: &str) -> &str {
    let commit =
        (7..=40).contains(&version.len()) && version.bytes().all(|b| b.is_ascii_hexdigit());
    if commit || version.eq_ignore_ascii_case("master") {
        "<toolchain>"
    } else {
        version
    }
}

/// Whether `name` is `owner/repo`, or `owner/repo/path`.
fn is_repository(name: &str) -> bool {
    let mut parts = name.split('/');
    let owner = parts.next().unwrap_or_default();
    let repo = parts.next().unwrap_or_default();
    !owner.is_empty() && !repo.is_empty() && !name.contains(char::is_whitespace)
}

/// Whether `digest` is an image's full digest: `sha256:` and 64 lowercase
/// hexadecimal characters.
fn is_digest(digest: &str) -> bool {
    digest
        .strip_prefix("sha256:")
        .is_some_and(|hex| is_hex(hex, 64))
}

/// Whether `text` is `length` lowercase hexadecimal characters.
fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATH: &str = ".github/workflows/ci.yml";

    /// A workflow that names what it runs in each form that the check
    /// passes.
    const SOUND: &str = "\
name: CI
on:
  push:
    branches: [main]
permissions: {}
jobs:
  build:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - name: Lint
        uses: docker://rhysd/actionlint:1.7.12@sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667
      - uses: github/codeql-action/upload-sarif@819595899d1cfe1cc8699600736abce75d59edb3 # v4.39.6
      - uses: ./.github/actions/build
      - uses: $/.github/actions/build
      - uses: 'dtolnay/rust-toolchain@d915a31d3cb64096b97269d1c7dd6373c82e7d31' # master
        with:
          toolchain: stable
  local:
    uses: ./.github/workflows/commit.yml
  remote:
    uses: \"octo-org/repo/.github/workflows/build.yml@3d3c42e5aac5ba805825da76410c181273ba90b1\" # v1
";

    /// A workflow whose one step, on line 6, names `reference`.
    fn step(reference: &str) -> String {
        format!(
            "on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: \
             {reference}\n"
        )
    }

    /// A workflow whose one step, from line 4, ends with `written`, on line 5.
    fn second_key(written: &str) -> String {
        format!("jobs:\n  build:\n    steps:\n      - name: Check out\n        {written}\n")
    }

    fn one(problems: Vec<String>) -> String {
        assert_eq!(problems.len(), 1, "{problems:#?}");
        problems.into_iter().next().expect("one problem")
    }

    #[test]
    fn a_path_here_a_full_commit_or_a_digest_passes() {
        assert_eq!(problems(PATH, SOUND), Vec::<String>::new());
        assert_eq!(problems(PATH, ""), Vec::<String>::new());
    }

    #[test]
    fn an_action_named_by_a_tag_a_branch_or_a_short_commit_fails() {
        let tag = one(problems(PATH, &step("actions/checkout@v7.0.1")));
        assert_eq!(
            tag,
            ".github/workflows/ci.yml:6: `uses: actions/checkout@v7.0.1` names an action by \
             `v7.0.1`, a tag, a branch or a short commit, which whoever can push to \
             actions/checkout can point at other code, and the job runs that code with its \
             token. Name it by its full commit, 40 lowercase hexadecimal characters, with the \
             version in a comment, as `uses: actions/checkout@<commit> # v7.0.1`: `gh api \
             repos/actions/checkout/commits/v7.0.1 --jq .sha` prints the commit (ADR 0030)."
        );
        for (reference, version) in [
            ("actions/checkout@3d3c42e", "3d3c42e"),
            (
                "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b",
                "3d3c42e5aac5ba805825da76410c181273ba90b",
            ),
            (
                "actions/checkout@3D3C42E5AAC5BA805825DA76410C181273BA90B1",
                "3D3C42E5AAC5BA805825DA76410C181273BA90B1",
            ),
            ("actions/checkout@main", "main"),
            ("dtolnay/rust-toolchain@master", "master"),
            ("dtolnay/rust-toolchain@stable", "stable"),
            ("taiki-e/install-action@stable", "stable"),
        ] {
            let problem = one(problems(PATH, &step(reference)));
            assert!(
                problem.starts_with(&format!(
                    ".github/workflows/ci.yml:6: `uses: {reference}` names an action by \
                     `{version}`, a tag, a branch or a short commit"
                )),
                "{problem}"
            );
        }

        // An action in a folder of its repository: the repository can move it.
        let folder = one(problems(
            PATH,
            &step("github/codeql-action/upload-sarif@v4"),
        ));
        assert!(
            folder.contains("whoever can push to github/codeql-action can point")
                && folder.contains("`uses: github/codeql-action/upload-sarif@<commit> # v4`")
                && folder.contains("`gh api repos/github/codeql-action/commits/v4 --jq .sha`"),
            "{folder}"
        );

        // A version comment pins nothing.
        let commented = one(problems(
            PATH,
            &step("actions/checkout@v7.0.1 # 3d3c42e5aac5ba805825da76410c181273ba90b1"),
        ));
        assert!(
            commented.starts_with(
                ".github/workflows/ci.yml:6: `uses: actions/checkout@v7.0.1` names an action"
            ),
            "{commented}"
        );
    }

    /// Since ADR 0073, every job names `dtolnay/rust-toolchain` by commit.
    /// Its `stable` branch fails as any branch does, whatever its job's
    /// token may do.
    #[test]
    fn the_toolchain_by_its_stable_branch_fails_in_every_job() {
        for (workflow, job) in [
            (
                "permissions:\n  contents: write\n",
                "    permissions:\n      contents: read\n",
            ),
            ("", "    permissions:\n      packages: write\n"),
            ("", "    permissions:\n      id-token: write\n"),
            ("permissions:\n  id-token: write\n", ""),
            ("", ""),
        ] {
            let text = format!(
                "{workflow}jobs:\n  build:\n{job}    steps:\n      - uses: \
                 dtolnay/rust-toolchain@stable\n        with:\n          toolchain: stable\n"
            );
            let line = text.lines().count() - 2;
            let problem = one(problems(PATH, &text));
            assert!(
                problem.starts_with(&format!(
                    ".github/workflows/ci.yml:{line}: `uses: dtolnay/rust-toolchain@stable` \
                     names an action by `stable`"
                )),
                "{text}{problem}"
            );
        }
    }

    /// ADR 0073: the action has only branches, and a commit of its master
    /// branch needs the toolchain as an input. The commit of another branch
    /// would not do.
    #[test]
    fn the_toolchain_by_a_branch_is_repaired_as_adr_0073_says() {
        assert_eq!(
            one(problems(PATH, &step("dtolnay/rust-toolchain@stable"))),
            ".github/workflows/ci.yml:6: `uses: dtolnay/rust-toolchain@stable` names an action by \
             `stable`, a tag, a branch or a short commit, which whoever can push to \
             dtolnay/rust-toolchain can point at other code, and the job runs that code with its \
             token. The action has no versions, only branches: name it by a full commit of its \
             master branch, with `# master` beside it, and give it the toolchain as its \
             `toolchain` input, which master needs, as the minimum-version job of \
             `pull-request.yml` does: `uses: dtolnay/rust-toolchain@<commit> # master`, with \
             `toolchain: stable` under `with:`. Name the commit that the other jobs name, which \
             Dependabot moves with them, or master's newest: `gh api \
             repos/dtolnay/rust-toolchain/commits/master --jq .sha` prints it (ADR 0073)."
        );
        // A branch named after a toolchain installs it. Master, or what may
        // be a commit, installs the one that the step asks for.
        for (reference, toolchain) in [
            ("dtolnay/rust-toolchain@nightly", "nightly"),
            ("dtolnay/rust-toolchain@1.94.1", "1.94.1"),
            ("dtolnay/rust-toolchain@master", "<toolchain>"),
            ("dtolnay/rust-toolchain@d915a31", "<toolchain>"),
            ("Dtolnay/Rust-Toolchain@stable", "stable"),
        ] {
            let problem = one(problems(PATH, &step(reference)));
            let name = reference
                .split_once('@')
                .map_or(reference, |(name, _)| name);
            assert!(
                problem.contains(&format!(
                    "`uses: {name}@<commit> # master`, with `toolchain: {toolchain}` under `with:`"
                )) && problem.contains(&format!("`gh api repos/{name}/commits/master --jq .sha`")),
                "{problem}"
            );
        }
        // Any other action is named by the commit that its version names.
        assert!(
            one(problems(PATH, &step("taiki-e/install-action@stable")))
                .ends_with("--jq .sha` prints the commit (ADR 0030).")
        );
    }

    #[test]
    fn an_image_without_its_full_digest_fails() {
        let tag = one(problems(PATH, &step("docker://rhysd/actionlint:1.7.12")));
        assert_eq!(
            tag,
            ".github/workflows/ci.yml:6: `uses: docker://rhysd/actionlint:1.7.12` names an image \
             by its tag, or its name alone, which whoever can push to its repository can point \
             at another image, and the job runs that image. Name it by its digest too, as `uses: \
             docker://rhysd/actionlint:1.7.12@sha256:<digest>`: `docker buildx imagetools \
             inspect rhysd/actionlint:1.7.12` prints the digest (ADR 0030)."
        );
        let bare = one(problems(PATH, &step("docker://rhysd/actionlint")));
        assert!(
            bare.contains(
                "`uses: docker://rhysd/actionlint` names an image by its tag, or its name alone"
            ),
            "{bare}"
        );
        for digest in [
            "sha256:b1934ee5".to_owned(),
            format!("sha256:{}", "B".repeat(64)),
            format!("sha512:{}", "b".repeat(128)),
        ] {
            let problem = one(problems(
                PATH,
                &step(&format!("docker://rhysd/actionlint:1.7.12@{digest}")),
            ));
            assert!(
                problem.contains(&format!(
                    "names an image by `{digest}`, which is not its full digest, `sha256:` and 64 \
                     lowercase hexadecimal characters. Name it by its digest, as `uses: \
                     docker://rhysd/actionlint:1.7.12@sha256:<digest>`"
                )),
                "{problem}"
            );
        }
    }

    #[test]
    fn a_reusable_workflow_named_by_a_tag_fails() {
        let workflow = "\
jobs:
  call:
    uses: octo-org/repo/.github/workflows/build.yml@v1
    secrets: inherit
";
        let problem = one(problems(PATH, workflow));
        assert!(
            problem.starts_with(
                ".github/workflows/ci.yml:3: `uses: octo-org/repo/.github/workflows/build.yml@v1` \
                 names a reusable workflow by `v1`"
            ) && problem.contains("`gh api repos/octo-org/repo/commits/v1 --jq .sha`"),
            "{problem}"
        );
    }

    #[test]
    fn a_reference_in_no_form_that_the_check_knows_fails() {
        for reference in [
            "actions/checkout",
            "checkout@v1",
            "/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "actions/checkout@v1@3d3c42e5aac5ba805825da76410c181273ba90b1",
            "${{ matrix.action }}",
            "''",
        ] {
            let problem = one(problems(PATH, &step(reference)));
            assert!(
                problem.contains(
                    "names nothing that the check reads. It passes a path in this repository, \
                     `./path` or `$/path`; an action or a reusable workflow by a full commit"
                ),
                "{reference}: {problem}"
            );
        }
    }

    #[test]
    fn a_job_or_a_step_in_flow_style_is_refused() {
        let flow_step = "\
jobs:
  build:
    steps:
      - {uses: actions/checkout@v7.0.1}
";
        assert_eq!(
            one(problems(PATH, flow_step)),
            ".github/workflows/ci.yml:4: the check cannot read this step: it is in flow style, in \
             braces or brackets. Write the step out in full, in block style, one key a line, so \
             that the check sees each `uses:` in it (ADR 0075)."
        );
        for (workflow, line, what) in [
            (
                "jobs:\n  build:\n    steps:\n      - [uses, actions/checkout@v7.0.1]\n",
                4,
                "step",
            ),
            (
                "jobs:\n  build:\n    steps: [{uses: actions/checkout@v7.0.1}]\n",
                3,
                "list of steps",
            ),
            (
                "jobs:\n  build: {steps: [{uses: actions/checkout@v7.0.1}]}\n",
                2,
                "job",
            ),
            (
                "jobs: {build: {steps: [{uses: actions/checkout@v7.0.1}]}}\n",
                1,
                "mapping of jobs",
            ),
        ] {
            let problem = one(problems(PATH, workflow));
            assert!(
                problem.starts_with(&format!(
                    ".github/workflows/ci.yml:{line}: the check cannot read this {what}: it is in \
                     flow style"
                )),
                "{problem}"
            );
        }
    }

    #[test]
    fn a_step_reused_by_an_alias_passes_only_when_what_it_reuses_names_nothing() {
        // As claude-code-review.yml reuses a step that runs a script.
        let script = "\
jobs:
  check:
    steps:
      - &review-needed
        name: Check if this head needs a review
        run: |
          echo needed=true >> \"$GITHUB_OUTPUT\"
  review:
    steps:
      # The step above, &review-needed, again.
      - *review-needed
";
        assert_eq!(problems(PATH, script), Vec::<String>::new());

        let action = "\
jobs:
  check:
    steps:
      - &checkout
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
  review:
    steps:
      - *checkout
";
        assert_eq!(
            one(problems(PATH, action)),
            ".github/workflows/ci.yml:8: this step, `*checkout`, reuses `&checkout`, from line 4, \
             which holds a `uses:`. The check reads each `uses:` where it is written, not \
             through an alias: write the step out in full, with its `uses:` (ADR 0075)."
        );

        // An anchor before a key marks the key, not the step.
        let on_a_key = "\
jobs:
  check:
    steps:
      - &checkout name: Check out
        run: echo
      - *checkout
";
        assert_eq!(
            one(problems(PATH, on_a_key)),
            ".github/workflows/ci.yml:6: the check cannot tell what this step, `*checkout`, \
             reuses: `&checkout`, on line 4, marks what the check does not read. Write the step \
             out in full (ADR 0075)."
        );

        let unknown = "jobs:\n  check:\n    steps:\n      - *checkout\n";
        assert_eq!(
            one(problems(PATH, unknown)),
            ".github/workflows/ci.yml:4: the check cannot tell what this step, `*checkout`, \
             reuses: no `&checkout` comes before it. Write the step out in full (ADR 0075)."
        );

        // YAML takes the last node of that name: here a `with:` that holds a
        // `uses:`, which the check skips.
        let marked_again = "\
jobs:
  check:
    steps:
      - &review-needed
        run: echo
      - run: echo
        with: &review-needed
          uses: actions/checkout@v7.0.1
      - *review-needed
";
        assert!(one(problems(PATH, marked_again)).starts_with(
            ".github/workflows/ci.yml:9: the check cannot tell what this step, \
                 `*review-needed`, reuses: `&review-needed`, on line 7, marks what the check does \
                 not read."
        ));
    }

    #[test]
    fn a_job_or_a_list_of_steps_reused_by_an_alias_passes_only_when_it_names_nothing() {
        let workflow = "\
jobs:
  lint: &lint
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
  lint-again: *lint
  test: &test
    steps: &steps
      - run: cargo test
  test-again: *test
  steps-again:
    steps: *steps
";
        assert_eq!(
            one(problems(PATH, workflow)),
            ".github/workflows/ci.yml:5: this job, `*lint`, reuses `&lint`, from line 2, which \
             holds a `uses:`. The check reads each `uses:` where it is written, not through an \
             alias: write the job out in full, with its `uses:` (ADR 0075)."
        );

        let steps = "\
jobs:
  lint:
    steps: &steps
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
  again:
    steps: *steps
";
        assert!(one(problems(PATH, steps)).starts_with(
            ".github/workflows/ci.yml:6: this list of steps, `*steps`, reuses `&steps`, from \
                 line 3, which holds a `uses:`."
        ));

        assert!(one(problems(PATH, "jobs: *jobs\n")).starts_with(
            ".github/workflows/ci.yml:1: the check cannot tell what this mapping of jobs, \
                 `*jobs`, reuses: no `&jobs` comes before it."
        ));
    }

    /// YAML reads an anchor only in a node's properties: before a key, before
    /// its value, or after an item's `-`. Text in a scalar that the check
    /// reads, such as a script, or in any block scalar, between `&lint` and
    /// `*lint`, is no anchor, and leaves the alias as it was.
    #[test]
    fn text_in_a_scalar_that_the_check_reads_is_no_anchor() {
        for (anchored, outcome) in [
            ("run: echo", None),
            (
                "uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1",
                Some(
                    "this step, `*lint`, reuses `&lint`, from line 4, which holds a `uses:`. The \
                     check reads each `uses:` where it is written",
                ),
            ),
        ] {
            for script in [
                // As #253 found it: a script on the line of its key.
                "run: echo &lint",
                "run: 'echo &lint'",
                "run: \"echo &lint\"",
                "name: Lint &lint",
                "name: \"Lint, &lint\"",
                "\"name, &lint\": Lint",
                "run: &script echo &lint",
                // A block scalar, whose lines are text whatever they hold.
                "run: |\n          echo &lint\n          &lint\n          - &lint\n          # &lint",
                "run: >-\n          &lint &lint\n\n          &lint",
                "run: &script |2-\n           &lint",
                // As #266 found it: a block scalar below a key that the check
                // skips, with its header after a key or an item's `-`.
                "env:\n          SCRIPT: |\n            &lint",
                "env:\n          A: >1- # &lint is text\n            echo\n\n            # &lint\n           \
                 - &lint\n          B: b",
                "with:\n          a:\n            - |+\n              &lint\n            - b: !!str |\n                \
                 &lint",
                "with:\n        - |\n          &lint {uses: a}",
                "env:\n          SCRIPT:\n            |\n             &lint",
            ] {
                let workflow = |text: &str| {
                    format!(
                        "jobs:\n  lint:\n    steps:\n      - &lint\n        {anchored}\n      - \
                         {text}\n      - *lint\n"
                    )
                };
                let with_text = workflow(script);
                let found = problems(PATH, &with_text);
                assert_eq!(
                    found,
                    problems(PATH, &workflow(&script.replace("&lint", "lint"))),
                    "{with_text}"
                );
                match outcome {
                    None => assert_eq!(found, Vec::<String>::new(), "{with_text}"),
                    Some(problem) => assert!(
                        one(found).starts_with(&format!(
                            ".github/workflows/ci.yml:{}: {problem}",
                            with_text.lines().count()
                        )),
                        "{with_text}"
                    ),
                }
            }
        }
    }

    /// Where the check does not read, or YAML may read flow style, it takes
    /// any word that starts with `&` for an anchor, and refuses an alias
    /// that may reuse it, rather than guess.
    #[test]
    fn text_that_the_check_does_not_read_may_be_an_anchor() {
        for (text, line) in [
            // Below a key that the check skips, such as a step's `env:`: a
            // plain scalar, on its key's line and where it goes on, and what
            // follows `|` where it is no block scalar's header.
            ("env:\n          SCRIPT: echo &lint", 7),
            ("env:\n          SCRIPT: echo\n            &lint", 8),
            ("env:\n          SCRIPT: |x\n            &lint", 8),
            // There too, text whose indentation counts from a key above its
            // header's line.
            (
                "env:\n          SCRIPT:\n            |3\n             &lint",
                9,
            ),
            // There too, a node after a block scalar, whose lines are those
            // indented further than its key or its item.
            (
                "env:\n          A: |\n            echo\n          B: &lint b",
                9,
            ),
            ("env:\n          A: |\n\n          B: &lint b", 9),
            (
                "with:\n          - a: |\n              echo\n            &lint b: c",
                9,
            ),
            (
                "with:\n          - |\n            echo\n          - &lint\n            uses: \
                 actions/checkout@v7.0.1",
                9,
            ),
            // A line indented further than a block scalar's key, but less
            // than its text, which its first line that is not blank, a blank
            // one before that, or its header sets: YAML reads no text there.
            ("run: |\n            echo\n          &lint", 8),
            ("run: |\n              \n          &lint", 8),
            ("env:\n          A: |4\n             &lint", 8),
            // A comment there ends the text.
            (
                "env:\n          A: |\n             echo\n            # echo\n             &lint",
                10,
            ),
            // Flow style, where `&lint` marks the mapping after it.
            (
                "run: echo\n        with: {a: b, c: &lint {uses: actions/checkout@v7.0.1}}",
                7,
            ),
            (
                "run: echo\n        with: [a, &lint {uses: actions/checkout@v7.0.1}]",
                7,
            ),
            // A `"` within a plain value opens no quote, so a `#` in the
            // quotes after it starts no comment.
            (
                "run: echo\n        with: {a: b \"c, d: \"e # f\", g: &lint {uses: actions/checkout@v7.0.1}}",
                7,
            ),
            // A bracket or a brace alone, where `&lint` marks the mapping on
            // the line below, as libyaml and go-yaml read it.
            (
                "run: echo\n        with: [&lint\n          {uses: actions/checkout@v7.0.1}]",
                7,
            ),
            (
                "run: echo\n        with: {? &lint\n          {uses: actions/checkout@v7.0.1} : x}",
                7,
            ),
            // A key, or what follows a value in quotes, that YAML may read
            // as flow style.
            ("run: echo\n        a, &lint b: c", 7),
            (
                "run: echo\n        name: \"Lint\", &lint {uses: actions/checkout@v7.0.1}",
                7,
            ),
            // A plain value that holds any other character of flow style,
            // which a line of a flow collection may hold.
            ("run: echo\n        name: Lint] &lint", 7),
            ("run: echo\n        name: Lint} &lint", 7),
            ("run: echo\n        name: Lint:x &lint", 7),
            // A value that YAML may read as more than a scalar: an item, an
            // explicit key, or an alias with more after it.
            ("run: echo\n        with: - &lint", 7),
            ("run: echo\n        with: ? &lint", 7),
            ("run: echo\n        with: *inputs &lint", 7),
            // A value that starts with a character that YAML reserves, or
            // with `|` or `>` but no block scalar's header.
            ("run: echo\n        with: @inputs &lint", 7),
            ("run: echo\n        with: |x &lint", 7),
        ] {
            let workflow = format!(
                "jobs:\n  lint:\n    steps:\n      - &lint\n        run: echo\n      - {text}\n      \
                 - *lint\n"
            );
            assert_eq!(
                one(problems(PATH, &workflow)),
                format!(
                    ".github/workflows/ci.yml:{}: the check cannot tell what this step, `*lint`, \
                     reuses: `&lint`, on line {line}, marks what the check does not read. Write \
                     the step out in full (ADR 0075).",
                    workflow.lines().count()
                ),
                "{workflow}"
            );
        }

        // A flow collection may go on over the lines below, where YAML takes
        // `&lint`, after a comma, for an anchor. The check skips those lines
        // with the key, `env`, and holds such an `&lint` an anchor. (A line
        // that it goes on to at the key's column is refused: see
        // `a_value_in_flow_style_or_in_quotes_goes_on_only_to_lines_indented_further`.)
        let flow = "\
jobs:
  lint:
    steps:
      - &lint
        run: echo
    env: { A: a,
      B: b, C: &lint {uses: actions/checkout@v7.0.1} }
  again:
    steps:
      - *lint
";
        assert!(one(problems(PATH, flow)).starts_with(
            ".github/workflows/ci.yml:10: the check cannot tell what this step, `*lint`, reuses: \
             `&lint`, on line 7, marks what the check does not read."
        ));
    }

    /// On a line that the check reads as a key and its value, an anchor in
    /// the properties of the key or of the value is one, and the last
    /// `&lint` before `*lint`, whatever an earlier `&lint` marks.
    #[test]
    fn an_anchor_before_a_key_or_its_value_is_the_last_before_an_alias() {
        for (text, line) in [
            ("&lint name: Lint", 6),
            ("name: &lint Lint", 6),
            ("run: &lint |\n          echo &lint", 6),
            ("run: echo\n        env: &lint\n          A: a", 7),
            ("run: echo\n        with: !!map &lint\n          a: b", 7),
            // A block scalar below a key that the check skips.
            ("env:\n          A: &lint |\n            &lint", 7),
        ] {
            let workflow = format!(
                "jobs:\n  lint:\n    steps:\n      - &lint\n        run: echo\n      - {text}\n      \
                 - *lint\n"
            );
            assert_eq!(
                one(problems(PATH, &workflow)),
                format!(
                    ".github/workflows/ci.yml:{}: the check cannot tell what this step, `*lint`, \
                     reuses: `&lint`, on line {line}, marks what the check does not read. Write \
                     the step out in full (ADR 0075).",
                    workflow.lines().count()
                ),
                "{workflow}"
            );
        }
    }

    /// In flow style, a value may follow the colon of a key in quotes with
    /// no space between them, as JSON writes it, so an anchor may start
    /// right after a colon: `{"a":&lint …}` marks the mapping after it.
    #[test]
    fn an_anchor_right_after_a_colon_marks_the_value_after_it() {
        for text in [
            "with: {\"a\":&lint {uses: docker://alpine:3.20}}",
            "with: {\"a\":'b', \"c\":&lint {uses: docker://alpine:3.20}}",
            // A `#` in quotes after a colon starts no comment.
            "with: {\"a\":\"b # c\", \"d\":&lint {uses: docker://alpine:3.20}}",
        ] {
            let workflow = format!(
                "jobs:\n  lint:\n    steps:\n      - &lint\n        run: echo\n      - run: echo\n        \
                 {text}\n      - *lint\n"
            );
            assert_eq!(
                one(problems(PATH, &workflow)),
                ".github/workflows/ci.yml:8: the check cannot tell what this step, `*lint`, \
                 reuses: `&lint`, on line 7, marks what the check does not read. Write the step \
                 out in full (ADR 0075).",
                "{workflow}"
            );
        }
    }

    /// YAML reads a carriage return that no line feed follows as a line
    /// break, and YAML 1.1, as libyaml reads it, U+0085, U+2028 and U+2029
    /// too. The check breaks lines only at a line feed, so it refuses each
    /// of them. A carriage return before a line feed ends a line, as before.
    #[test]
    fn a_line_break_without_a_line_feed_is_refused() {
        for (written, what, reader) in [
            ("\r", "a carriage return that no line feed follows", "YAML"),
            ("\u{85}", "U+0085, the next line character", "YAML 1.1"),
            ("\u{2028}", "U+2028, the line separator", "YAML 1.1"),
            ("\u{2029}", "U+2029, the paragraph separator", "YAML 1.1"),
        ] {
            // Before a step, and before a key of the step on its line.
            for after in [
                "run: echo{}      - uses: docker://alpine:3.20",
                "name: Lint{}        uses: docker://alpine:3.20",
            ] {
                let workflow = format!(
                    "jobs:\n  build:\n    steps:\n      - {}\n",
                    after.replace("{}", written)
                );
                assert_eq!(
                    one(problems(PATH, &workflow)),
                    format!(
                        ".github/workflows/ci.yml:4: the check cannot read this line: it holds \
                         {what}, which {reader} reads as a line break, though the check breaks \
                         lines only at a line feed. End each line with `\\n` or `\\r\\n`, and \
                         write no other line break (ADR 0075)."
                    ),
                    "{workflow:?}"
                );
            }
        }

        assert_eq!(
            problems(PATH, &SOUND.replace('\n', "\r\n")),
            Vec::<String>::new()
        );
        let crlf = one(problems(
            PATH,
            &step("actions/checkout@v7.0.1").replace('\n', "\r\n"),
        ));
        assert!(
            crlf.starts_with(".github/workflows/ci.yml:6: `uses: actions/checkout@v7.0.1` names"),
            "{crlf}"
        );
    }

    /// YAML takes only spaces and tabs for blanks, where Rust's `trim` takes
    /// all of Unicode's white space. So for YAML, a `uses:` whose full commit
    /// or digest a no-break space follows names a tag or a branch of that
    /// name, which whoever can push to the repository can move, and a `#`
    /// after one starts no comment. And some YAML readers skip a byte order
    /// mark at the start of any line, which the check reads as the line's
    /// first character, and YamlDotNet 16.3.0 skips a NUL where a token may
    /// start, such as before or after a key's name, which the check reads as
    /// part of the name, and takes one for the end of a comment. So the check
    /// refuses a line that holds either, or any other control character but a
    /// tab, before it reads the file (ADR 0158).
    #[test]
    fn a_blank_that_yaml_reads_otherwise_is_refused() {
        let commit = "3d3c42e5aac5ba805825da76410c181273ba90b1";
        let digest = "sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667";
        let refused = |number: usize, code: &str| {
            vec![format!(
                ".github/workflows/ci.yml:{number}: the check cannot read this line: it holds \
                 U+{code}, which YAML readers may read otherwise than the check: white space \
                 other than a space or a tab, which YAML reads as part of a name or a value, a \
                 control character other than a tab, which some skip or refuse, or a byte order \
                 mark after the start of the file, which some skip. Take it out, or write a space, \
                 a tab or a line feed in its place, so that a `uses:` names its full commit or \
                 digest alone (ADR 0158)."
            )]
        };
        for (blank, code) in [
            ("\u{a0}", "00A0"),
            ("\u{2003}", "2003"),
            ("\u{3000}", "3000"),
        ] {
            // After the commit, before a comment or a space, and inside it.
            let after = format!("{commit}{blank}");
            let (start, end) = commit.split_at(20);
            for version in [
                after.clone(),
                format!("{after}# v7.0.1"),
                format!("{after} # v7.0.1"),
                format!("{start}{blank}{end}"),
            ] {
                // A step's action, and a job's reusable workflow.
                let workflow = step(&format!("actions/checkout@{version}"));
                assert_eq!(problems(PATH, &workflow), refused(6, code), "{workflow:?}");
                let workflow = format!(
                    "jobs:\n  remote:\n    uses: octo-org/repo/.github/workflows/build.yml@{version}\n"
                );
                assert_eq!(problems(PATH, &workflow), refused(3, code), "{workflow:?}");
            }
            // An image's digest.
            let (start, end) = digest.split_at(30);
            for image in [
                format!("docker://alpine@{digest}{blank}"),
                format!("docker://alpine@{start}{blank}{end}"),
            ] {
                let workflow = step(&image);
                assert_eq!(problems(PATH, &workflow), refused(6, code), "{workflow:?}");
            }
        }

        // libyaml skips the mark and reads the rest of the line where it is,
        // as a key of the step above, which runs `owner/repo@main`.
        let marked = "jobs:\n  build:\n    steps:\n      - name: Install\n\u{feff}       uses: owner/repo@main\n";
        assert_eq!(problems(PATH, marked), refused(5, "FEFF"));
        // YamlDotNet 16.3.0 skips a NUL before a key's name, and reads the
        // key after it: a step's `uses:`, or a job's.
        for (workflow, number) in [
            (
                "jobs:\n  build:\n    steps:\n      - \0uses: owner/repo@main\n",
                4,
            ),
            (
                "jobs:\n  remote:\n    \0uses: octo-org/repo/.github/workflows/build.yml@main\n",
                3,
            ),
            // And at the start of the file, and after a key's name, where it
            // hid from the check every job, every step of a job, or a `uses:`.
            (
                "\0jobs:\n  build:\n    steps:\n      - uses: owner/repo@main\n",
                1,
            ),
            (
                "jobs\0:\n  build:\n    steps:\n      - uses: owner/repo@main\n",
                1,
            ),
            (
                "jobs:\n  build:\n    steps\0:\n      - uses: owner/repo@main\n",
                3,
            ),
            (
                "jobs:\n  build:\n    steps:\n      - uses\0: owner/repo@main\n",
                4,
            ),
            (
                "jobs:\n  remote:\n    uses\0: octo-org/repo/.github/workflows/build.yml@main\n",
                3,
            ),
            // And in a comment, which it takes for the comment's end: it
            // reads the rest of the line as a step, which the check skipped.
            (
                "jobs:\n  build:\n    steps:\n    #\0- uses: owner/repo@main\n",
                4,
            ),
        ] {
            assert_eq!(
                problems(PATH, workflow),
                refused(number, "0000"),
                "{workflow:?}"
            );
        }
        // The mark that may start a file is no line's.
        assert_eq!(
            problems(PATH, &format!("\u{feff}{SOUND}")),
            Vec::<String>::new()
        );
        // The check refuses such a line wherever it is, as in a script, since
        // it cannot tell where a value ends before it reads the file.
        let script = "jobs:\n  build:\n    steps:\n      - run: |\n          echo\u{a0}done\n";
        assert_eq!(problems(PATH, script), refused(5, "00A0"));
    }

    /// The names of repositories and images, commits and digests are ASCII,
    /// so a character in a reference that is not may be a letter that looks
    /// like another, or one that cannot be seen, which no blank of YAML is
    /// (ADR 0158). A path in this repository names its own files, which the
    /// check leaves to review.
    #[test]
    fn a_reference_that_is_not_ascii_is_refused() {
        let commit = "3d3c42e5aac5ba805825da76410c181273ba90b1";
        let digest = "sha256:b1934ee5f1c509618f2508e6eb47ee0d3520686341fec936f3b79331f9315667";
        for (reference, code) in [
            // A Cyrillic letter, and characters that cannot be seen: a zero
            // width space, a word joiner and a zero width joiner.
            (format!("\u{430}ctions/checkout@{commit}"), "0430"),
            (format!("actions/checkout\u{200b}@{commit}"), "200B"),
            (format!("actions/checkout@{commit}\u{200b}"), "200B"),
            (
                format!("octo-org/repo/.github/workflows/build.yml\u{2060}@{commit}"),
                "2060",
            ),
            (format!("docker://\u{430}lpine@{digest}"), "0430"),
            (format!("docker://alpine@{digest}\u{200d}"), "200D"),
        ] {
            let expected = format!(
                "`uses: {reference}` holds U+{code}, which is not ASCII, though the names of \
                 repositories and images, commits and digests are: it may be a letter that looks \
                 like another, or one that cannot be seen. Write the reference in ASCII alone, \
                 with the full commit or digest alone after its `@` (ADR 0158)."
            );
            assert_eq!(
                one(problems(PATH, &step(&reference))),
                format!(".github/workflows/ci.yml:6: {expected}"),
                "{reference:?}"
            );
            let workflow = format!("jobs:\n  remote:\n    uses: {reference}\n");
            assert_eq!(
                one(problems(PATH, &workflow)),
                format!(".github/workflows/ci.yml:3: {expected}"),
                "{workflow:?}"
            );
        }
        for path in [
            "./.github/actions/\u{30d3}\u{30eb}\u{30c9}",
            "$/.github/\u{e9}tape",
        ] {
            assert_eq!(problems(PATH, &step(path)), Vec::<String>::new(), "{path}");
        }
        // A comment is no part of the reference.
        let commented = step(&format!(
            "actions/checkout@{commit} # v7.0.1, \u{e9}t\u{e9}"
        ));
        assert_eq!(problems(PATH, &commented), Vec::<String>::new());
    }

    /// Some YAML readers, libyaml's family among them, read the lines of a
    /// value in flow style, or in quotes, at any indentation, where the check
    /// reads each line by its indentation. So each line below the first of
    /// such a value is indented further than its key, and otherwise the
    /// check refuses the line, rather than read it as a key or a step.
    #[test]
    fn a_value_in_flow_style_or_in_quotes_goes_on_only_to_lines_indented_further() {
        let flow = "a value in flow style, in braces or brackets,";
        let quotes = "a value in quotes,";
        let key = "its key there";
        for (value, line, what, start, holder) in [
            // At a job's keys, at the steps' items and at the step's keys.
            ("with: { a: b,\n    c: d }", 6, flow, 5, key),
            ("with: { a: b,\n      c: d }", 6, flow, 5, key),
            ("with: [a,\n        b]", 6, flow, 5, key),
            ("with:\n          a: [x,\n    b: c]", 7, flow, 6, key),
            ("env:\n          A: \"a\n    b: c\"", 7, quotes, 6, key),
            ("name: 'a\n    b: c'", 6, quotes, 5, key),
            ("name: \"a\n        uses: ./b\"", 6, quotes, 5, key),
            // A quote in a value in flow style, and a value below its key.
            ("with: {a: \"b\n    c\"}", 6, flow, 5, key),
            ("with:\n          [a,\n          b]", 7, flow, 6, "line 6"),
            (
                "with:\n          - - [a,\n           b]",
                7,
                flow,
                6,
                "the `-` before it there",
            ),
        ] {
            let workflow = format!(
                "jobs:\n  build:\n    steps:\n      - run: echo\n        {value}\n      - uses: \
                 docker://alpine:3.20\n"
            );
            assert_eq!(
                one(problems(PATH, &workflow)),
                format!(
                    ".github/workflows/ci.yml:{line}: the check cannot read this line: it is part \
                     of {what} that starts on line {start}, and some YAML readers, libyaml's \
                     family among them, read such a value's lines at any indentation, though the \
                     check reads each line by its indentation. Write the value on one line, or \
                     indent each of its lines below line {start} further than {holder} (ADR \
                     0075)."
                ),
                "{workflow}"
            );
        }

        // At a job's keys, where the check would read `B` as a key, and the
        // line of `&lint` as one whose anchors it knows.
        let at_the_keys = "\
jobs:
  lint:
    steps:
      - &lint
        run: echo
    env: { A: a,
    B: b, C: &lint {uses: actions/checkout@v7.0.1} }
  again:
    steps:
      - *lint
";
        assert_eq!(
            one(problems(PATH, at_the_keys)),
            ".github/workflows/ci.yml:7: the check cannot read this line: it is part of a value in \
             flow style, in braces or brackets, that starts on line 6, and some YAML readers, \
             libyaml's family among them, read such a value's lines at any indentation, though \
             the check reads each line by its indentation. Write the value on one line, or indent \
             each of its lines below line 6 further than its key there (ADR 0075)."
        );

        // Indented further than its key, such a value is read as YAML reads
        // it, and so is the step after it, whose tag is refused. What looks
        // like flow style or quotes in a plain or a block scalar is text.
        let further = "\
jobs:
  build:
    steps:
      - run: echo
        with: { a: b,
          c: [d,
         e] }
        env:
          A: \"a
            b: c\"
          B: 'a
           ''b'''
      - name: 'Lint, \"a
          [x'
        if: a
          [b
        run: |
          {
          \"c
        env:
          A:
            |3
             [b
      - uses: docker://alpine:3.20
";
        let problem = one(problems(PATH, further));
        assert!(
            problem.starts_with(".github/workflows/ci.yml:24: `uses: docker://alpine:3.20` names"),
            "{problem}"
        );
    }

    /// YAML readers differ on where a plain scalar in flow style ends: some
    /// only where YAML 1.2 says, at a `:` that white space or a flow
    /// indicator follows, and others at any `?`, or they refuse a `:` that
    /// no white space follows. Where ending it at any `:` or `?` changes
    /// where a scalar in quotes or a comment starts, or where the value
    /// ends, they may read different keys, values and anchors, and the check
    /// refuses the line. Where it changes nothing, the check reads on.
    #[test]
    fn a_value_in_flow_style_that_yaml_readers_read_differently_is_refused() {
        for (value, line, start) in [
            // In quotes, or a plain scalar, after the colon.
            ("with: {a:\"b, c: d\", e: f}", 5, 5),
            ("with: {a:'b # c', d: e,\n          f: g}", 5, 5),
            // In quotes, or a plain scalar, after the question mark.
            ("with: {a?\"b\", c: d}", 5, 5),
            // A comment, or a plain scalar, after the colon.
            ("with: [a:#b, c]", 5, 5),
            // At the start of a node.
            ("with: [a, :\"b, c\"]", 5, 5),
            // On a line that the value goes on to.
            ("with: {a: b,\n          c:'d # e', f: g}", 6, 5),
        ] {
            let workflow = format!(
                "jobs:\n  build:\n    steps:\n      - run: echo\n        {value}\n      - uses: \
                 actions/checkout@v7.0.1\n"
            );
            assert_eq!(
                one(problems(PATH, &workflow)),
                format!(
                    ".github/workflows/ci.yml:{line}: the check cannot read this line: YAML \
                     readers differ on what it holds of the value in flow style, in braces or \
                     brackets, that starts on line {start}, as some read a `:` or a `?` in a \
                     plain scalar there as part of it, and others end the scalar there, or \
                     refuse it. Write each such scalar of that value in quotes (ADR 0075)."
                ),
                "{workflow}"
            );
        }

        // Where the readers agree, the check reads on, and refuses the tag
        // of the step after the value.
        for value in [
            "with: {url: http://example.com/a?b=c#d, e: f}",
            "with: {\"a\":\"b # c\", 'd':'e', f: [g]}",
            "with: {a: \"b:c\", d: 'e?f', g: h:i}",
            "with: {a: b,\n          c: d}",
        ] {
            let workflow = format!(
                "jobs:\n  build:\n    steps:\n      - run: echo\n        {value}\n      - uses: \
                 actions/checkout@v7.0.1\n"
            );
            let problem = one(problems(PATH, &workflow));
            let line = 6 + value.matches('\n').count();
            assert!(
                problem.starts_with(&format!(
                    ".github/workflows/ci.yml:{line}: `uses: actions/checkout@v7.0.1` names"
                )),
                "{workflow}\n{problem}"
            );
        }
    }

    /// What no `uses:` names is left to review (ADR 0075, ADR 0081): the
    /// images that a job's `container:` and `services:` start, and those
    /// that a script starts; what a step's local action runs, after a
    /// checkout of another repository too; and the steps of a composite
    /// action, whose file is not a workflow.
    #[test]
    fn what_the_check_leaves_to_review_passes() {
        let workflow = "\
jobs:
  build:
    runs-on: ubuntu-latest
    container: node:22
    services:
      cache:
        image: redis:7
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          repository: octo-org/other
          persist-credentials: false
      - uses: ./.github/actions/build
      - run: docker run --rm alpine:3.20 true
";
        assert_eq!(problems(PATH, workflow), Vec::<String>::new());

        let fixture = crate::Fixture::new();
        fixture.write(".github/workflows/ci.yml", workflow);
        fixture.write(
            ".github/actions/build/action.yml",
            "runs:\n  using: composite\n  steps:\n    - uses: actions/checkout@v7.0.1\n",
        );
        assert_eq!(check(&fixture.0), Vec::<String>::new());
    }

    #[test]
    fn block_scalars_and_the_values_of_other_keys_hold_no_reference() {
        let workflow = "\
on:
  workflow_call:
    inputs:
      uses:
        type: string
env:
  uses: actions/checkout@v7.0.1
jobs:
  build:
    if: |
      uses: actions/checkout@v7.0.1
    steps:
      - run: |
          uses: actions/checkout@v7.0.1
          - uses: actions/checkout@v7.0.1

          # uses: actions/checkout@v7.0.1
      - name: >-
          uses: actions/checkout@v7.0.1
        uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          uses: actions/checkout@v7.0.1
          prompt: |
            jobs:
              build:
                steps:
                  - uses: actions/checkout@v7.0.1
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with: {uses: actions/checkout@v7.0.1}
";
        assert_eq!(problems(PATH, workflow), Vec::<String>::new());
    }

    #[test]
    fn a_reference_that_the_check_cannot_read_is_refused() {
        for (written, why) in [
            (
                "uses: |\n          actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
                "it is a block scalar, after `|` or `>`",
            ),
            (
                "uses:\n          actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
                "nothing follows `uses:` on its line",
            ),
            (
                "uses: actions/checkout@v7.0.1\n          3d3c42e5aac5ba805825da76410c181273ba90b1",
                "it goes on over the lines below",
            ),
            (
                "uses: &checkout actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
                "it has an anchor, `&`, before a value on its line",
            ),
            ("uses: *checkout", "it is an alias"),
            (
                "uses: !!str actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
                "it has a tag, `!`",
            ),
            (
                "uses: \"actions/checkout@\\x76\"",
                "it is in quotes that the check does not read: with an escape, left open, or \
                 followed by more",
            ),
            (
                "uses: 'actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
                "it is in quotes that the check does not read: with an escape, left open, or \
                 followed by more",
            ),
        ] {
            assert_eq!(
                one(problems(PATH, &second_key(written))),
                format!(
                    ".github/workflows/ci.yml:5: the check cannot read what this `uses:` names: \
                     {why}. Write the reference on the line of `uses:`, plain or in quotes, \
                     without an anchor, an alias or a tag (ADR 0075)."
                )
            );
        }
    }

    #[test]
    fn keys_are_read_in_quotes_in_any_case_and_after_an_anchor() {
        for key in ["\"uses\"", "'uses'", "Uses", "USES", "&key uses"] {
            let workflow = step("actions/checkout@v7.0.1").replace("- uses:", &format!("- {key}:"));
            let problem = one(problems(PATH, &workflow));
            assert!(
                problem.starts_with(
                    ".github/workflows/ci.yml:6: `uses: actions/checkout@v7.0.1` names an action"
                ),
                "{key}: {problem}"
            );
        }
        let workflow = "\
\"jobs\":
  build:
    'Steps':
      - name: Check out
        'uses': \"actions/checkout@v7.0.1\"
";
        assert!(one(problems(PATH, workflow)).starts_with(
            ".github/workflows/ci.yml:5: `uses: actions/checkout@v7.0.1` names an action"
        ));
    }

    #[test]
    fn a_list_whose_items_start_at_its_keys_column_is_read() {
        let workflow = "\
jobs:
  build:
    steps:
    - run: echo
    -
      uses: actions/checkout@v7.0.1
    runs-on: ubuntu-latest
  test:
    needs:
    - build
    uses: octo-org/repo/.github/workflows/test.yml@v1
";
        let found = problems(PATH, workflow);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with(".github/workflows/ci.yml:6: `uses: actions/checkout@v7.0.1`"),
            "{}",
            found[0]
        );
        assert!(
            found[1].starts_with(
                ".github/workflows/ci.yml:11: `uses: octo-org/repo/.github/workflows/test.yml@v1` \
                 names a reusable workflow"
            ),
            "{}",
            found[1]
        );
    }

    #[test]
    fn a_key_that_the_check_cannot_read_is_refused_where_a_job_or_a_step_may_be() {
        for (written, why) in [
            (
                "<<: *defaults",
                "a merge key, `<<`, brings in keys that the check does not read",
            ),
            (
                "? uses\n        : actions/checkout@v7.0.1",
                "its key is explicit, after `?`",
            ),
            (
                "!!str uses: actions/checkout@v7.0.1",
                "its key has a tag, `!`",
            ),
            (
                "\"u\\x73es\": actions/checkout@v7.0.1",
                "its key is in quotes that the check does not read: with an escape, or left open",
            ),
            ("*key : actions/checkout@v7.0.1", "its key is an alias"),
        ] {
            let found = problems(PATH, &second_key(written));
            assert_eq!(
                found.first(),
                Some(&format!(
                    ".github/workflows/ci.yml:5: the check cannot read this step: {why}. Write \
                     the step out in full, in block style, one key a line, so that the check sees \
                     each `uses:` in it (ADR 0075)."
                )),
                "{found:#?}"
            );
        }
        for (workflow, what) in [
            ("<<: *defaults\non: push\n", "workflow"),
            ("jobs:\n  <<: *defaults\n", "mapping of jobs"),
            ("jobs:\n  build:\n    <<: *defaults\n", "job"),
        ] {
            let problem = one(problems(PATH, workflow));
            assert!(
                problem.contains(&format!(
                    "the check cannot read this {what}: a merge key, `<<`, brings in keys"
                )),
                "{problem}"
            );
        }
    }

    #[test]
    fn what_is_not_the_mapping_or_list_it_should_be_is_refused() {
        for (workflow, line, what, why) in [
            (
                "- on: push\n- name: CI\n",
                1,
                "workflow",
                "the line is not a key and its value",
            ),
            (
                "on: push\n---\nname: CI\n",
                2,
                "workflow",
                "the line is not a key and its value",
            ),
            (
                "  on: push\nname: CI\n",
                2,
                "workflow",
                "the line is less indented than the first key",
            ),
            (
                "jobs:\n  - build\n",
                2,
                "mapping of jobs",
                "it is not a mapping of keys",
            ),
            (
                "jobs:\n  build:\n    runs-on: ubuntu-latest\n   steps:\n      - uses: \
                 actions/checkout@v7.0.1\n",
                4,
                "mapping of jobs",
                "the line is indented further than the keys before it",
            ),
            (
                "jobs:\n  build: ubuntu-latest\n",
                2,
                "job",
                "it is a single value",
            ),
            (
                "jobs:\n  build:\n    steps:\n      uses: actions/checkout@v7.0.1\n",
                4,
                "list of steps",
                "it is not a list",
            ),
            (
                "jobs:\n  build:\n    steps:\n      - actions/checkout@v7.0.1\n",
                4,
                "step",
                "it is a single value",
            ),
            (
                "jobs:\n  build:\n    steps:\n      -\n        - uses: actions/checkout@v7.0.1\n",
                5,
                "step",
                "it is not a mapping of keys",
            ),
        ] {
            assert_eq!(
                one(problems(PATH, workflow)),
                format!(
                    ".github/workflows/ci.yml:{line}: the check cannot read this {what}: {why}. \
                     Write the {what} out in full, in block style, one key a line, so that the \
                     check sees each `uses:` in it (ADR 0075)."
                ),
                "{workflow}"
            );
        }
        // An empty step is no step of the next one.
        let empty =
            "jobs:\n  build:\n    steps:\n      - &empty\n      - uses: actions/checkout@v7.0.1\n";
        assert!(one(problems(PATH, empty)).starts_with(
            ".github/workflows/ci.yml:5: `uses: actions/checkout@v7.0.1` names an action"
        ));
    }

    #[test]
    fn problems_come_in_the_order_of_their_lines() {
        let workflow = "\
jobs:
  build:
    steps:
      - *checkout
      - uses: actions/checkout@v7.0.1
";
        let found = problems(PATH, workflow);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with(".github/workflows/ci.yml:4: the check cannot tell what"),
            "{found:#?}"
        );
        assert!(
            found[1].starts_with(".github/workflows/ci.yml:5: `uses: actions/checkout@v7.0.1`"),
            "{found:#?}"
        );
    }

    #[test]
    fn a_document_start_or_a_byte_order_mark_may_open_the_workflow() {
        assert_eq!(
            problems(PATH, &format!("---\n{SOUND}")),
            Vec::<String>::new()
        );
        assert_eq!(
            problems(PATH, &format!("\u{feff}{SOUND}")),
            Vec::<String>::new()
        );
        let after = one(problems(
            PATH,
            &format!("--- # a workflow\n{}", step("actions/checkout@v7.0.1")),
        ));
        assert!(after.starts_with(".github/workflows/ci.yml:7: "), "{after}");
    }

    #[test]
    fn checking_reads_each_yml_and_yaml_file_of_the_folder_and_nothing_else() {
        let fixture = crate::Fixture::new();
        let tagged = step("actions/checkout@v7.0.1");
        fixture.write(".github/workflows/sound.yml", SOUND);
        fixture.write(".github/workflows/b.yaml", &tagged);
        fixture.write(".github/workflows/a.yml", &tagged);
        fixture.write(".github/workflows/README.md", &tagged);
        fixture.write(".github/workflows/old/c.yml", &tagged);
        fixture.write(".github/workflows/folder.yml/d.yml", &tagged);
        fixture.write(".github/dependabot.yml", &tagged);

        let found = check(&fixture.0);
        assert_eq!(found.len(), 2, "{found:#?}");
        assert!(
            found[0].starts_with(".github/workflows/a.yml:6: `uses: actions/checkout@v7.0.1`"),
            "{}",
            found[0]
        );
        assert!(
            found[1].starts_with(".github/workflows/b.yaml:6: `uses: actions/checkout@v7.0.1`"),
            "{}",
            found[1]
        );

        // A repository without workflows has none to check.
        assert_eq!(check(&crate::Fixture::new().0), Vec::<String>::new());
    }

    /// Opening a named pipe waits until something opens it to write. The
    /// check reports an entry with a workflow's name that is neither a file
    /// nor a folder, such as a pipe, without opening it, and so returns.
    #[cfg(unix)]
    #[test]
    fn what_is_neither_a_file_nor_a_folder_is_reported_without_being_opened() {
        let fixture = crate::Fixture::new();
        fixture.write(".github/workflows/sound.yml", SOUND);
        let pipe = fixture.0.join(WORKFLOWS).join("x.yml");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .expect("run mkfifo");
        assert!(made.success(), "mkfifo {}", pipe.display());

        let (sender, receiver) = std::sync::mpsc::channel();
        let root = fixture.0.clone();
        // A check that opens the pipe waits for ever: this thread with it.
        let _checking = std::thread::spawn(move || sender.send(check(&root)));
        let found = receiver
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("the check returns within a second");
        assert_eq!(
            found,
            [
                ".github/workflows/x.yml is neither a file nor a folder, but something such as a \
              named pipe or a device, which no commit can hold, so it is no workflow. The check \
              does not open it, since reading it may wait for ever: remove it, or move it out of \
              .github/workflows."
            ]
        );
    }

    /// A link is checked as what it leads to: a file is read, a folder is
    /// skipped, a device is reported without being opened, and a link that
    /// leads nowhere cannot be read.
    #[cfg(unix)]
    #[test]
    fn a_link_is_checked_as_what_it_leads_to() {
        let fixture = crate::Fixture::new();
        let tagged = step("actions/checkout@v7.0.1");
        fixture.write("elsewhere/tagged.yml", &tagged);
        fixture.write("elsewhere/folder/a.yml", &tagged);
        fixture.write(".github/workflows/sound.yml", SOUND);
        let workflows = fixture.0.join(WORKFLOWS);
        for (target, name) in [
            ("elsewhere/tagged.yml", "file.yml"),
            ("elsewhere/folder", "folder.yml"),
            ("elsewhere/gone.yml", "gone.yml"),
            // A commit may hold a link to a device.
            ("/dev/null", "device.yml"),
        ] {
            std::os::unix::fs::symlink(fixture.0.join(target), workflows.join(name))
                .expect("make a link");
        }

        let found = check(&fixture.0);
        assert_eq!(found.len(), 3, "{found:#?}");
        assert_eq!(
            found[0],
            ".github/workflows/device.yml is a link to something that is neither a file nor a \
             folder, such as a named pipe or a device, so it is no workflow. The check does not \
             open it, since reading it may wait for ever: remove it, or move it out of \
             .github/workflows."
        );
        assert!(
            found[1].starts_with(".github/workflows/file.yml:6: `uses: actions/checkout@v7.0.1`"),
            "{}",
            found[1]
        );
        assert!(
            found[2].starts_with(&format!(
                "Could not read {}: ",
                workflows.join("gone.yml").display()
            )) && found[2].ends_with(". Make it readable, or remove it."),
            "{}",
            found[2]
        );
    }
}
