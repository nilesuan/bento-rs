//! What `cargo xtask new-module` and `cargo xtask new-use-case` share: the
//! templates in `xtask/templates/`, the names that go in place of theirs,
//! and the additions to files that are there already.
//!
//! A template is code as this repository writes it, for a module called
//! `warehouse` that keeps tiny widgets. That is two words, so that each way
//! of writing them (`tiny_widget`, `TinyWidget`, `tiny-widget`) differs, and
//! a name written the same way can take its place. `<app>` is the project's
//! name. A file's own path is written with them too, and ends in `.tmpl`, so
//! that nothing else reads a template as code.
//!
//! An addition goes where a text of the file says, inside the brackets that
//! the text opens. The text is looked for in the file's tokens, so one in a
//! comment is passed over, and brackets close where the compiler closes
//! them. Everything is worked out before anything is written.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    ops::Range,
    path::{Path, PathBuf},
};

use proc_macro2::{Delimiter, TokenStream, TokenTree};

use crate::{
    architecture::{self, entries},
    rename::binary_name,
};

/// Where the templates are.
pub(crate) const TEMPLATES: &str = "xtask/templates";

/// A name in words, such as `line item`, to be written in every way that
/// code writes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Name(Vec<String>);

impl Name {
    /// Reads `line_item`: words of lower-case letters. No digits: GraphQL
    /// and Rust disagree on where a word that follows one starts.
    pub fn snake(text: &str) -> Option<Self> {
        let words: Vec<String> = text.split('_').map(str::to_owned).collect();
        words
            .iter()
            .all(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase()))
            .then_some(Self(words))
    }

    /// Reads `LineItem`: words of letters, each starting with a capital.
    pub fn pascal(text: &str) -> Option<Self> {
        let mut words: Vec<String> = Vec::new();
        for c in text.chars() {
            if c.is_ascii_uppercase() {
                words.push(String::new());
            } else if !c.is_ascii_lowercase() {
                return None;
            }
            words.last_mut()?.push(c.to_ascii_lowercase());
        }
        (!words.is_empty()).then_some(Self(words))
    }

    /// The name with an `s`, as more than one of them: `line items`.
    pub fn plural(&self) -> Self {
        let mut words = self.0.clone();
        if let Some(last) = words.last_mut() {
            *last = with_s(last);
        }
        Self(words)
    }

    /// A verb with the `s` of what someone does: `marks paid`.
    pub fn third_person(&self) -> Self {
        let mut words = self.0.clone();
        if let Some(first) = words.first_mut() {
            *first = with_s(first);
        }
        Self(words)
    }

    /// What is left of `other` once `self`, its end, is taken away: the verb
    /// of `cancel invoice`, for `invoice`.
    pub fn verb_of(&self, other: &Self) -> Option<Self> {
        let verb = other.0.strip_suffix(self.0.as_slice())?;
        (!verb.is_empty()).then(|| Self(verb.to_vec()))
    }

    /// `line_item`.
    pub fn to_snake(&self) -> String {
        self.0.join("_")
    }

    /// `line-item`.
    pub fn to_kebab(&self) -> String {
        self.0.join("-")
    }

    /// `line item`.
    pub fn to_words(&self) -> String {
        self.0.join(" ")
    }

    /// `LineItem`.
    pub fn to_pascal(&self) -> String {
        self.0.iter().map(|word| capital(word)).collect()
    }

    /// `lineItem`.
    pub fn to_camel(&self) -> String {
        let (first, rest) = self.0.split_first().expect("a name has a word");
        let rest: String = rest.iter().map(|word| capital(word)).collect();
        first.clone() + &rest
    }

    /// Every way of writing it, always in the same order.
    fn forms(&self) -> [String; 7] {
        [
            self.to_snake(),
            self.to_snake().to_uppercase(),
            self.to_kebab(),
            self.to_words(),
            capital(&self.to_words()),
            self.to_pascal(),
            self.to_camel(),
        ]
    }

    /// Whether it is said with `an` rather than `a`.
    fn starts_with_a_vowel(&self) -> bool {
        let word = self.to_words();
        let sounds_like_you = ["uni", "use", "usa", "uti", "eu", "one"];
        word.starts_with("hour")
            || word.starts_with(['a', 'e', 'i', 'o', 'u'])
                && !sounds_like_you.iter().any(|start| word.starts_with(start))
    }
}

/// `word` with a capital.
fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map(|first| first.to_ascii_uppercase().to_string() + chars.as_str())
        .unwrap_or_default()
}

/// `word` with the `s` of a plural, or of a verb: `invoices`, `categories`,
/// `boxes`.
pub(crate) fn with_s(word: &str) -> String {
    let vowels = ['a', 'e', 'i', 'o', 'u'];
    match word.strip_suffix('y') {
        Some(stem) if !stem.ends_with(vowels) => format!("{stem}ies"),
        _ if ["s", "x", "z", "ch", "sh"]
            .iter()
            .any(|end| word.ends_with(end)) =>
        {
            format!("{word}es")
        }
        _ => format!("{word}s"),
    }
}

/// What goes in place of each of a template's names.
#[derive(Debug, Clone, Default)]
pub(crate) struct Names {
    /// Each stand-in, in one way of writing it, and the name in the same.
    pairs: Vec<(String, String)>,
    /// Those after an `a`, where the name takes `an`.
    after_an_article: Vec<(String, String)>,
}

impl Names {
    /// The names that every template has a stand-in for: the module's, the
    /// entity's, of which the module keeps many, and the project's.
    pub fn of(root: &Path, module: &Name, entity: &Name) -> Result<Self, String> {
        let manifest = "server/Cargo.toml";
        let text = fs::read_to_string(root.join(manifest))
            .map_err(|err| format!("could not read {manifest}: {err}"))?;
        let app = binary_name(&text)
            .ok_or_else(|| format!("could not find the [[bin]] name in {manifest}"))?;
        let word = |text| Name::snake(text).expect("lower-case words");
        Ok(Self::default()
            .with_text("<app>", &app)
            .with(&word("warehouse"), module)
            .with_noun(&word("tiny_widget"), entity))
    }

    /// Puts `name` in place of `stand_in`, in every way of writing it.
    pub fn with(mut self, stand_in: &Name, name: &Name) -> Self {
        self.pairs
            .extend(stand_in.forms().into_iter().zip(name.forms()));
        self
    }

    /// As [`with`](Self::with), for something that there is more than one
    /// of, and that an article comes before: `a tiny widget` becomes `an
    /// invoice`.
    pub fn with_noun(mut self, stand_in: &Name, name: &Name) -> Self {
        if name.starts_with_a_vowel() {
            for (from, to) in stand_in.forms().into_iter().zip(name.forms()) {
                for between in [" ", "_", " `", " [`"] {
                    for article in ["a", "A"] {
                        self.after_an_article.push((
                            format!("{article}{between}{from}"),
                            format!("{article}n{between}{to}"),
                        ));
                    }
                }
            }
        }
        self.with(stand_in, name)
            .with(&stand_in.plural(), &name.plural())
    }

    /// Puts `text` in place of `stand_in`, as it is.
    pub fn with_text(mut self, stand_in: &str, text: &str) -> Self {
        self.pairs.push((stand_in.to_owned(), text.to_owned()));
        self
    }

    /// `template` with each name in place of its stand-in: where two start
    /// at one place, the longer one's. What was put in is not read again,
    /// so a name may hold a stand-in.
    pub fn fill(&self, template: &str) -> String {
        let mut filled = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(next) = rest.chars().next() {
            // An article is a word of its own, not the end of another.
            let articles = if filled.ends_with(char::is_alphanumeric) {
                &[][..]
            } else {
                &self.after_an_article[..]
            };
            let longest = self
                .pairs
                .iter()
                .chain(articles)
                .filter(|(from, _)| rest.starts_with(from.as_str()))
                .max_by_key(|(from, _)| from.len());
            let (from, to) = match longest {
                Some((from, to)) => (from.len(), to.as_str()),
                None => (next.len_utf8(), &rest[..next.len_utf8()]),
            };
            filled.push_str(to);
            rest = &rest[from..];
        }
        filled
    }
}

/// Where an addition goes in a file.
///
/// Each text is the file's own, as a template writes it, and starts where
/// some of the code does. With several, each is looked for after the one
/// before. The last one opens the brackets that the addition goes in, where
/// it goes in some.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum At {
    /// First inside the brackets.
    Start(&'static [&'static str]),
    /// Last inside the brackets, whose entries end in a comma.
    End(&'static [&'static str]),
    /// Last inside the brackets of a block, such as a function's.
    EndOfBlock(&'static [&'static str]),
    /// After the last entry in the brackets, or in the file when no text
    /// names any, that ends in `,` or `;` and holds the second text.
    After(&'static [&'static str], &'static str),
    /// Above the line that the last text starts on, and its comments.
    Above(&'static [&'static str]),
    /// At the end of the file, but above its tests.
    EndOfFile,
    /// Below the last line that holds the text, in a file that is no Rust
    /// code.
    BelowLine(&'static str),
}

/// A file's Rust code, read for where its brackets and its entries are.
struct Code<'a> {
    text: &'a str,
    tokens: TokenStream,
    /// Where each token starts.
    starts: BTreeSet<usize>,
    /// The groups, by where each one's bracket opens.
    groups: BTreeMap<usize, proc_macro2::Group>,
}

/// What is inside a pair of brackets, or in a whole file.
struct Inside {
    /// From after the opening bracket to before the closing one.
    range: Range<usize>,
    tokens: TokenStream,
}

impl<'a> Code<'a> {
    fn read(text: &'a str) -> Result<Self, String> {
        let tokens: TokenStream = text
            .parse()
            .map_err(|err| format!("is not Rust code: {err}"))?;
        let mut code = Self {
            text,
            tokens: tokens.clone(),
            starts: BTreeSet::new(),
            groups: BTreeMap::new(),
        };
        code.visit(tokens);
        Ok(code)
    }

    fn visit(&mut self, tokens: TokenStream) {
        for token in tokens {
            self.starts.insert(token.span().byte_range().start);
            if let TokenTree::Group(group) = token {
                self.visit(group.stream());
                self.groups
                    .insert(group.span_open().byte_range().start, group);
            }
        }
    }

    /// Where the last of `texts` is.
    fn find(&self, texts: &[String]) -> Option<Range<usize>> {
        let mut found = 0..0;
        for text in texts {
            let after = found.end;
            let start = self.text[after..]
                .match_indices(text.as_str())
                .map(|(at, _)| after + at)
                .find(|start| self.starts.contains(start))?;
            found = start..start + text.len();
        }
        Some(found)
    }

    /// What is in the brackets that the last of `texts` opens, or in the
    /// whole file when there are none.
    fn inside(&self, texts: &[String]) -> Option<Inside> {
        if texts.is_empty() {
            return Some(Inside {
                range: 0..self.text.len(),
                tokens: self.tokens.clone(),
            });
        }
        let opening = self.find(texts)?.end.checked_sub(1)?;
        let group = self.groups.get(&opening)?;
        Some(Inside {
            range: group.span_open().byte_range().end..group.span_close().byte_range().start,
            tokens: group.stream(),
        })
    }

    /// What the file's `use` lines name.
    fn imported(&self) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        let mut in_import = false;
        for token in self.tokens.clone() {
            match &token {
                TokenTree::Ident(ident) if ident == "use" => in_import = true,
                TokenTree::Punct(mark) if mark.as_char() == ';' => in_import = false,
                _ if in_import => identifiers(token, &mut names),
                _ => {}
            }
        }
        names
    }

    /// Where the first `use` of a crate is, after those of the standard
    /// library, which are kept apart.
    fn first_import(&self) -> Option<usize> {
        let standard = ["use std", "use core", "use alloc"];
        self.starts.iter().copied().find(|start| {
            let line = &self.text[*start..];
            line.starts_with("use ") && !standard.iter().any(|text| line.starts_with(text))
        })
    }

    /// The end of the last entry in those brackets that ends in `,` or `;`
    /// and holds `text`.
    fn last_entry(&self, texts: &[String], holding: &str) -> Option<usize> {
        let mut tokens = self.inside(texts)?.tokens.into_iter().peekable();
        let mut start = None;
        let mut last = None;
        while let Some(token) = tokens.next() {
            let range = token.span().byte_range();
            let entry = *start.get_or_insert(range.start)..range.end;
            match token {
                TokenTree::Punct(mark) if matches!(mark.as_char(), ',' | ';') => {
                    if self.text[entry.clone()].contains(holding) {
                        last = Some(entry.end);
                    }
                    start = None;
                }
                // An item such as a function ends with its block.
                TokenTree::Group(group)
                    if group.delimiter() == Delimiter::Brace
                        && !matches!(tokens.peek(), Some(TokenTree::Punct(next)) if next.as_char() != '#') =>
                {
                    start = None;
                }
                _ => {}
            }
        }
        last
    }
}

/// Adds every identifier in `token` to `names`.
fn identifiers(token: TokenTree, names: &mut BTreeSet<String>) {
    match token {
        TokenTree::Ident(ident) => {
            names.insert(ident.to_string());
        }
        TokenTree::Group(group) => {
            for token in group.stream() {
                identifiers(token, names);
            }
        }
        _ => {}
    }
}

/// The start of the line that `at` is on.
fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |end| end + 1)
}

/// The start of the line after the one that `at` is on.
fn next_line(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |end| at + end + 1)
}

/// `text` with `addition`, some lines of code, where `at` says, or `None`
/// if there is no such place.
fn add(text: &str, at: At, addition: &str, names: &Names) -> Result<Option<String>, String> {
    let fill = |texts: &[&str]| {
        texts
            .iter()
            .map(|text| names.fill(text))
            .collect::<Vec<_>>()
    };
    let insert = |place: usize, lines: &str| {
        let (before, after) = text.split_at(place);
        format!("{before}{lines}{after}")
    };
    let lines = format!("{addition}\n");
    if let At::BelowLine(holding) = at {
        let found = text.rfind(&names.fill(holding));
        return Ok(found.map(|at| insert(next_line(text, at), &lines)));
    }
    let code = Code::read(text)?;
    Ok(match at {
        At::BelowLine(_) => None,
        At::Start(texts) => code
            .inside(&fill(texts))
            .map(|inside| insert(inside.range.start, &format!("\n{addition}"))),
        At::End(texts) | At::EndOfBlock(texts) => code.inside(&fill(texts)).map(|inside| {
            // On a line of its own, when the closing bracket has one.
            let line = line_start(text, inside.range.end).max(inside.range.start);
            let own_line = text[line..inside.range.end].trim().is_empty();
            let place = if own_line { line } else { inside.range.end };
            let with_it = insert(place, &lines);
            let last = inside.tokens.into_iter().last();
            let needs_a_comma =
                matches!(at, At::End(_)) && !matches!(&last, None | Some(TokenTree::Punct(_)));
            match last.filter(|_| needs_a_comma) {
                Some(last) => {
                    let (before, after) = with_it.split_at(last.span().byte_range().end);
                    format!("{before},{after}")
                }
                None => with_it,
            }
        }),
        At::After(texts, holding) => {
            code.last_entry(&fill(texts), &names.fill(holding))
                .map(|end| {
                    let next = next_line(text, end);
                    let rest = text[end..next].trim();
                    if rest.is_empty() || rest.starts_with("//") {
                        insert(next, &lines)
                    } else {
                        insert(end, &format!("\n{lines}"))
                    }
                })
        }
        At::Above(texts) => code.find(&fill(texts)).map(|found| {
            let mut place = line_start(text, found.start);
            while let Some(above) = place.checked_sub(1).map(|end| line_start(text, end)) {
                let line = text[above..place].trim_start();
                if !line.starts_with("//") && !line.starts_with("#[") {
                    break;
                }
                place = above;
            }
            insert(place, &lines)
        }),
        At::EndOfFile => {
            let tests = code.find(&["#[cfg(test)]\nmod tests {".to_owned()]);
            Some(match tests {
                Some(tests) => insert(tests.start, &format!("{lines}\n")),
                None => insert(text.len(), &format!("\n{lines}")),
            })
        }
    })
}

/// A file to write: its whole text, and whether it is new.
struct Planned {
    text: String,
    new: bool,
}

/// What a command will write, worked out before it writes any of it.
pub(crate) struct Plan<'a> {
    root: &'a Path,
    names: Names,
    /// By their paths from the root.
    files: BTreeMap<PathBuf, Planned>,
    /// The additions that had no place, each as someone would make it.
    by_hand: Vec<String>,
}

/// What a command wrote, by paths from the root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub new: Vec<PathBuf>,
    pub changed: Vec<PathBuf>,
    /// What to add by hand, where the project's files no longer have the
    /// place that it goes in.
    pub by_hand: Vec<String>,
}

impl<'a> Plan<'a> {
    pub fn new(root: &'a Path, names: Names) -> Self {
        Self {
            root,
            names,
            files: BTreeMap::new(),
            by_hand: Vec::new(),
        }
    }

    /// `text` with this plan's names in place of a template's.
    pub fn fill(&self, text: &str) -> String {
        self.names.fill(text)
    }

    /// Adds a new file: a template's path and text, filled in.
    pub fn create(&mut self, path: &str, template: &str) -> Result<(), String> {
        let path = PathBuf::from(self.fill(path));
        if self.files.contains_key(&path) || self.root.join(&path).exists() {
            return Err(format!("{} is there already", path.display()));
        }
        let text = self.fill(template);
        self.files.insert(path, Planned { text, new: true });
        Ok(())
    }

    /// The text of a file as the plan leaves it so far.
    pub fn read(&mut self, path: &str) -> Result<&mut String, String> {
        let path = PathBuf::from(self.fill(path));
        let file = match self.files.entry(path) {
            std::collections::btree_map::Entry::Occupied(known) => known.into_mut(),
            std::collections::btree_map::Entry::Vacant(unknown) => {
                let text = fs::read_to_string(self.root.join(unknown.key()))
                    .map_err(|err| format!("could not read {}: {err}", unknown.key().display()))?;
                unknown.insert(Planned { text, new: false })
            }
        };
        Ok(&mut file.text)
    }

    /// Adds `addition` to the file at `path`, where `at` says, or to what is
    /// left to do by hand if the file has no such place.
    pub fn add(&mut self, path: &str, at: At, addition: &str) -> Result<(), String> {
        let names = self.names.clone();
        let addition = names.fill(addition);
        let added = match self.read(path) {
            Ok(text) => add(text, at, &addition, &names)
                .map_err(|err| format!("{} {err}", names.fill(path)))?
                .map(|changed| *text = changed),
            Err(_) => None,
        };
        if added.is_none() {
            self.by_hand.push(format!(
                "in {}, {}:\n\n{}",
                names.fill(path),
                names.fill(&at.to_string()),
                indented(&addition)
            ));
        }
        Ok(())
    }

    /// Adds `by` to the whole number that comes right after `text`.
    pub fn raise(&mut self, path: &str, text: &str, by: u32) {
        let raised = self.read(path).ok().and_then(|file| {
            let after = file.find(text)? + text.len();
            let start = file.len() - file[after..].trim_start().len();
            let end = start + file[start..].find(|c: char| !c.is_ascii_digit())?;
            let number: u32 = file[start..end].parse().ok()?;
            file.replace_range(start..end, &(number + by).to_string());
            Some(())
        });
        if raised.is_none() {
            self.by_hand
                .push(format!("in {path}, {by} more in `{text} …`"));
        }
    }

    /// Imports `name` of `krate` into the Rust file at `path`, unless the
    /// file imports it already.
    pub fn import(&mut self, path: &str, krate: &str, name: &str) -> Result<(), String> {
        let text = self.read(path)?;
        let code = Code::read(text).map_err(|err| format!("{path} {err}"))?;
        if code.imported().contains(name) {
            return Ok(());
        }
        let list = code.inside(&[format!("use {krate}::{{")]);
        let (place, import) = match (list, code.first_import()) {
            (Some(list), _) => (list.range.start, format!("{name}, ")),
            (None, Some(first)) => (first, format!("use {krate}::{name};\n")),
            (None, None) => {
                self.by_hand
                    .push(format!("in {path}, `use {krate}::{name};`"));
                return Ok(());
            }
        };
        text.insert_str(place, &import);
        Ok(())
    }

    /// Writes every file. A new one never over a file that someone else has
    /// written since.
    pub fn write(self) -> Result<Written, String> {
        let mut written = Written {
            new: Vec::new(),
            changed: Vec::new(),
            by_hand: self.by_hand,
        };
        for (path, file) in self.files {
            let full = self.root.join(&path);
            let result = if file.new {
                full.parent()
                    .map_or(Ok(()), fs::create_dir_all)
                    .and_then(|()| fs::File::create_new(&full))
                    .and_then(|mut new| new.write_all(file.text.as_bytes()))
            } else {
                fs::write(&full, &file.text)
            };
            result.map_err(|err| format!("could not write {}: {err}", path.display()))?;
            if file.new {
                written.new.push(path);
            } else {
                written.changed.push(path);
            }
        }
        Ok(written)
    }
}

/// Where the addition goes, for someone who makes it by hand.
impl std::fmt::Display for At {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let last = |texts: &'static [&'static str]| texts.last().copied().unwrap_or_default();
        match self {
            Self::Start(texts) => write!(f, "first in `{} …`", last(texts)),
            Self::End(texts) | Self::EndOfBlock(texts) => write!(f, "last in `{} …`", last(texts)),
            Self::After(_, holding) => write!(f, "after the last `{}`", holding.trim()),
            Self::Above(texts) => write!(f, "above `{}`", last(texts)),
            Self::EndOfFile => write!(f, "at the end"),
            Self::BelowLine(holding) => write!(f, "below the last line with `{}`", holding.trim()),
        }
    }
}

/// `text`, each line moved in.
fn indented(text: &str) -> String {
    text.lines()
        .map(|line| format!("    {line}").trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every template under `folder`, by its path from there without `.tmpl`,
/// with its text.
pub(crate) fn templates(root: &Path, folder: &str) -> Result<Vec<(String, String)>, String> {
    let folder = root.join(TEMPLATES).join(folder);
    let mut found = Vec::new();
    let mut folders = vec![folder.clone()];
    while let Some(next) = folders.pop() {
        for path in entries(&next)? {
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let text = fs::read_to_string(&path)
                .map_err(|err| format!("could not read {}: {err}", path.display()))?;
            let name = path.strip_prefix(&folder).unwrap_or(&path);
            let name = name.to_string_lossy().replace('\\', "/");
            if let Some(name) = name.strip_suffix(".tmpl") {
                found.push((name.to_owned(), text));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// What is left once the files are written: formats `packages`, brings the
/// API's snapshots and the built-in policies' in step, and checks the
/// architecture. It builds the server, so what does not compile shows here.
pub fn finish(root: &Path, packages: &[String]) -> Result<(), String> {
    let packages = packages.iter().flat_map(|name| ["-p", name]);
    let format: Vec<&str> = ["fmt"].into_iter().chain(packages).collect();
    run_cargo(root, &format)?;
    run_cargo(
        root,
        &[
            "test",
            "-p",
            "server",
            "--test",
            "api",
            "--",
            "schema",
            "openapi",
            "built_ins",
        ],
    )?;
    let violations = architecture::check(root)?;
    if violations.is_empty() {
        println!("architecture: ok");
        Ok(())
    } else {
        Err(violations.join("\n\n"))
    }
}

/// Runs Cargo with `arguments`, and with leave to update the snapshots.
fn run_cargo(root: &Path, arguments: &[&str]) -> Result<(), String> {
    let command = format!("cargo {}", arguments.join(" "));
    eprintln!("running `{command}`");
    let status = crate::cargo(root)
        .args(arguments)
        .env("UPDATE_SNAPSHOTS", "1")
        .status()
        .map_err(|err| format!("could not run `{command}`: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{command}` failed: it says why above"))
    }
}

/// The first stand-in of a template that a command left in what it wrote into
/// `copy`, a copy of this workspace, and the line that holds it.
///
/// A project may be called `tiny-shop`, and have a `warehouse`: only the lines
/// that its own files do not have count, without its name.
#[cfg(test)]
pub(crate) fn stand_in_left(copy: &crate::Fixture, written: &Written) -> Option<String> {
    let stand_ins = [
        "warehouse",
        "tiny",
        "buff",
        "<app>",
        "<use_cases>",
        "<field>",
        "<tests>",
        "<row-id>",
    ];
    let app = binary_name(&copy.read("server/Cargo.toml")).expect("the project has a name");
    written.new.iter().chain(&written.changed).find_map(|path| {
        let known = fs::read_to_string(crate::workspace_root().join(path)).unwrap_or_default();
        let known: BTreeSet<&str> = known.lines().collect();
        let text = copy.read(path);
        let line = text.lines().find(|line| {
            let written = line.replace(&app, "").to_lowercase();
            !known.contains(line) && stand_ins.iter().any(|left| written.contains(left))
        })?;
        Some(format!("{}: {line}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fixture;

    fn name(words: &str) -> Name {
        Name::snake(words).expect("a name")
    }

    /// What the templates of a module `module` that keeps `entity` are
    /// filled with, in a project called `my-api`.
    fn names(module: &str, entity: &str) -> Names {
        let project = Fixture::new();
        project.write("server/Cargo.toml", "[[bin]]\nname = \"my-api\"\n");
        Names::of(&project.0, &name(module), &name(entity)).expect("the project has a name")
    }

    #[test]
    fn a_name_is_read_from_snake_and_from_pascal_case() {
        assert_eq!(Name::pascal("LineItem"), Some(name("line_item")));
        for wrong in ["", "Item", "line-item", "line__item", "item_", "item2", "é"] {
            assert_eq!(Name::snake(wrong), None, "{wrong}");
        }
        for wrong in ["", "item", "Line_Item", "Item2", "É"] {
            assert_eq!(Name::pascal(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn an_s_is_added_as_english_spells_it() {
        for (one, many) in [
            ("invoice", "invoices"),
            ("category", "categories"),
            ("day", "days"),
            ("status", "statuses"),
            ("box", "boxes"),
            ("match", "matches"),
            ("wish", "wishes"),
        ] {
            assert_eq!(with_s(one), many);
        }
        assert_eq!(name("line_item").plural(), name("line_items"));
        assert_eq!(name("mark_paid").third_person(), name("marks_paid"));
    }

    #[test]
    fn a_verb_is_what_comes_before_the_name_it_acts_on() {
        let item = name("item");
        assert_eq!(item.verb_of(&name("mark_item")), Some(name("mark")));
        assert_eq!(item.verb_of(&name("item")), None, "no verb");
        assert_eq!(item.verb_of(&name("mark_invoice")), None);
    }

    #[test]
    fn a_name_goes_in_the_place_of_its_stand_in_in_each_way_of_writing_it() {
        let names = names("billing", "line_item");
        for (template, filled) in [
            ("warehouse Warehouse WAREHOUSE", "billing Billing BILLING"),
            ("tiny_widget TINY_WIDGET", "line_item LINE_ITEM"),
            ("tiny-widget `tiny widget`", "line-item `line item`"),
            ("Tiny widget TinyWidget", "Line item LineItem"),
            ("tinyWidget TinyWidgetId", "lineItem LineItemId"),
            ("tiny_widgets TinyWidgets", "line_items LineItems"),
            ("urn:<app>::warehouse:é", "urn:my-api::billing:é"),
        ] {
            assert_eq!(names.fill(template), filled);
        }
        // The plural is its own word, not the name and an `s`.
        let names = self::names("catalogue", "category");
        assert_eq!(names.fill("tiny_widgets"), "categories");
        // And what a name puts in is not read again.
        let names = self::names("shop", "warehouse");
        assert_eq!(names.fill("warehouse tiny_widget"), "shop warehouse");
    }

    #[test]
    fn an_article_agrees_with_the_name_after_it() {
        let invoice = names("billing", "invoice");
        for (template, filled) in [
            (
                "A tiny widget is a tiny widget.",
                "An invoice is an invoice.",
            ),
            ("fn a_tiny_widget_at()", "fn an_invoice_at()"),
            (
                "a `TinyWidget`, a [`TinyWidget`]",
                "an `Invoice`, an [`Invoice`]",
            ),
            ("delta tiny_widget", "delta invoice"),
            ("the tiny widget of a warehouse", "the invoice of a billing"),
        ] {
            assert_eq!(invoice.fill(template), filled);
        }
        for (entity, article) in [
            ("ticket", "a"),
            ("umbrella", "an"),
            ("user", "a"),
            ("unit", "a"),
            ("hour", "an"),
        ] {
            let filled = names("support", entity).fill("a tiny widget");
            assert_eq!(filled, format!("{article} {entity}"));
        }
    }

    /// `text` with `addition` where `at` says, or `None`.
    fn added(text: &str, at: At, addition: &str) -> Option<String> {
        add(text, at, addition, &Names::default()).expect("Rust code")
    }

    #[test]
    fn an_addition_goes_first_or_last_in_the_brackets_that_a_text_opens() {
        let list = "const A: &[u8] = &[\n    1,\n];\nconst B: &[u8] = &[\n    2,\n];\n";
        assert_eq!(
            added(list, At::Start(&["const B: &[u8] = &["]), "    0,").as_deref(),
            Some("const A: &[u8] = &[\n    1,\n];\nconst B: &[u8] = &[\n    0,\n    2,\n];\n")
        );
        assert_eq!(
            added(list, At::End(&["const A: &[u8] = &["]), "    0,").as_deref(),
            Some("const A: &[u8] = &[\n    1,\n    0,\n];\nconst B: &[u8] = &[\n    2,\n];\n")
        );
        assert_eq!(added(list, At::End(&["const C: &[u8] = &["]), "0,"), None);
    }

    /// `cargo fmt` drops the last comma of a list on one line, and puts the
    /// lines of one that grew back on their own.
    #[test]
    fn an_addition_last_in_a_list_follows_a_comma() {
        let end = At::End(&["Query("]);
        assert_eq!(
            added("Query(A, B);", end, "C,").as_deref(),
            Some("Query(A, B,C,\n);")
        );
        assert_eq!(
            added("Query(A, B,);", end, "C,").as_deref(),
            Some("Query(A, B,C,\n);")
        );
        assert_eq!(
            added("Query();", end, "C,").as_deref(),
            Some("Query(C,\n);")
        );
        // A block has none: its last expression is what it returns.
        assert_eq!(
            added(
                "fn f() {\n    a()\n}\n",
                At::EndOfBlock(&["fn f() {"]),
                "    .b()"
            )
            .as_deref(),
            Some("fn f() {\n    a()\n    .b()\n}\n")
        );
    }

    /// Each text is looked for after the one before, in code alone, and the
    /// brackets close where the compiler closes them.
    #[test]
    fn a_place_is_found_in_the_code_and_not_in_what_only_looks_like_it() {
        let text =
            "// new([ here ])\nfn a() { x(\"new([\"); new([1]) }\nfn b() { new([')', 2]) }\n";
        assert_eq!(
            added(text, At::End(&["new(["]), "0,").as_deref(),
            Some(
                "// new([ here ])\nfn a() { x(\"new([\"); new([1,0,\n]) }\nfn b() { new([')', 2]) }\n"
            )
        );
        assert_eq!(
            added(text, At::End(&["fn b() {", "new(["]), "0,").as_deref(),
            Some(
                "// new([ here ])\nfn a() { x(\"new([\"); new([1]) }\nfn b() { new([')', 2,0,\n]) }\n"
            )
        );
    }

    #[test]
    fn an_addition_goes_after_the_last_entry_that_holds_a_text() {
        let text = "mod a;\nmod b; // why\n\nuse c;\n\nfn mod_d() {\n    mod_e();\n}\n";
        assert_eq!(
            added(text, At::After(&[], "mod "), "mod z;").as_deref(),
            Some("mod a;\nmod b; // why\nmod z;\n\nuse c;\n\nfn mod_d() {\n    mod_e();\n}\n")
        );
        let list = "struct S {\n    a: A, b: B,\n    c: C,\n}\n";
        assert_eq!(
            added(list, At::After(&["struct S {"], "a: "), "    z: Z,").as_deref(),
            Some("struct S {\n    a: A,\n    z: Z,\n b: B,\n    c: C,\n}\n")
        );
        assert_eq!(added(text, At::After(&[], "static "), "static Z;"), None);
    }

    /// An entry may hold a block, and an item that is one ends with it.
    #[test]
    fn an_entry_ends_with_its_mark_or_as_an_item_with_its_block() {
        let text = "pub use a::A;\npub use b::{B, C};\nfn f() {}\n";
        assert_eq!(
            added(text, At::After(&[], "pub use "), "pub use z::Z;").as_deref(),
            Some("pub use a::A;\npub use b::{B, C};\npub use z::Z;\nfn f() {}\n")
        );
        for next in ["const C: u8 = 1;", "#[allow(x)]\nconst C: u8 = 1;"] {
            let text = format!("mod a;\nmod tests {{\n    mod b {{}}\n}}\n{next}\n");
            assert_eq!(
                added(&text, At::After(&[], "mod "), "mod z;"),
                Some(text.replace("mod a;\n", "mod a;\nmod z;\n"))
            );
        }
    }

    #[test]
    fn an_addition_above_a_line_goes_above_its_comments_too() {
        let text = "fn f() {\n    a();\n    // Why b.\n    #[allow(x)]\n    b();\n}\n";
        assert_eq!(
            added(text, At::Above(&["fn f() {", "b()"]), "    z();").as_deref(),
            Some("fn f() {\n    a();\n    z();\n    // Why b.\n    #[allow(x)]\n    b();\n}\n")
        );
    }

    #[test]
    fn an_addition_at_the_end_of_a_file_goes_above_its_tests() {
        assert_eq!(
            added("fn a() {}\n", At::EndOfFile, "fn z() {}").as_deref(),
            Some("fn a() {}\n\nfn z() {}\n")
        );
        let tested = "fn a() {}\n\n#[cfg(test)]\nmod tests {}\n";
        assert_eq!(
            added(tested, At::EndOfFile, "fn z() {}").as_deref(),
            Some("fn a() {}\n\nfn z() {}\n\n#[cfg(test)]\nmod tests {}\n")
        );
    }

    #[test]
    fn an_addition_to_a_manifest_goes_below_the_last_line_that_holds_a_text() {
        let text = "a = 1\nb = 1\nc = 2\n";
        assert_eq!(
            added(text, At::BelowLine(" = 1"), "z = 1").as_deref(),
            Some("a = 1\nb = 1\nz = 1\nc = 2\n")
        );
        assert_eq!(added(text, At::BelowLine(" = 3"), "z = 3"), None);
    }

    #[test]
    fn a_plan_writes_nothing_until_it_is_whole_and_never_over_a_new_file() {
        let project = Fixture::new();
        project.write("known.rs", "mod a;\n");
        let text = |path: &str| fs::read_to_string(project.0.join(path)).ok();
        let mut plan = Plan::new(&project.0, Names::default());

        plan.create("deep/new.rs", "fn new() {}\n")
            .expect("it is new");
        plan.add("known.rs", At::After(&[], "mod "), "mod new;")
            .expect("Rust code");
        plan.add("known.rs", At::After(&[], "mod "), "mod newer;")
            .expect("Rust code");
        let taken = plan.create("known.rs", "").expect_err("it is there");
        let twice = plan.create("deep/new.rs", "").expect_err("it is planned");
        assert_eq!(taken, "known.rs is there already");
        assert_eq!(twice, "deep/new.rs is there already");
        assert_eq!(text("deep/new.rs"), None);
        assert_eq!(text("known.rs").as_deref(), Some("mod a;\n"));

        let written = plan.write().expect("write");
        assert_eq!(written.new, [PathBuf::from("deep/new.rs")]);
        assert_eq!(written.changed, [PathBuf::from("known.rs")]);
        assert_eq!(written.by_hand, [""; 0]);
        assert_eq!(text("deep/new.rs").as_deref(), Some("fn new() {}\n"));
        assert_eq!(
            text("known.rs").as_deref(),
            Some("mod a;\nmod new;\nmod newer;\n")
        );

        let mut late = Plan::new(&project.0, Names::default());
        late.create("late.rs", "mine").expect("it is new");
        project.write("late.rs", "someone else's");
        late.write().expect_err("someone wrote it since");
        assert_eq!(text("late.rs").as_deref(), Some("someone else's"));
    }

    /// A project may have moved what the additions go next to: it gets the
    /// rest, and is told what to add where.
    #[test]
    fn what_has_no_place_is_left_to_add_by_hand() {
        let project = Fixture::new();
        project.write("server/Cargo.toml", "[[bin]]\nname = \"my-api\"\n");
        project.write(
            "known.rs",
            "const ROUTES: usize = 9;\nconst SIZE: usize = N;\n",
        );
        let names = Names::of(&project.0, &name("billing"), &name("invoice")).expect("names");
        let mut plan = Plan::new(&project.0, names);

        plan.add("gone.rs", At::EndOfFile, "fn warehouse() {\n    1\n}")
            .expect("no error");
        plan.add("known.rs", At::End(&["Query("]), "Warehouse,")
            .expect("no error");
        plan.raise("known.rs", "const ROUTES: usize =", 2);
        plan.raise("known.rs", "const SIZE: usize =", 2);
        plan.raise("known.rs", "const LISTS: usize =", 1);

        let written = plan.write().expect("write");
        assert_eq!(
            written.by_hand,
            [
                "in gone.rs, at the end:\n\n    fn billing() {\n        1\n    }",
                "in known.rs, last in `Query( …`:\n\n    Billing,",
                "in known.rs, 2 more in `const SIZE: usize = …`",
                "in known.rs, 1 more in `const LISTS: usize = …`",
            ]
        );
        assert_eq!(
            fs::read_to_string(project.0.join("known.rs")).expect("read"),
            "const ROUTES: usize = 11;\nconst SIZE: usize = N;\n"
        );
    }

    #[test]
    fn a_name_is_imported_once_next_to_the_crates_others() {
        for (text, imported) in [
            ("use std::fmt;\n\nuse web::{Json, Path};\n", None),
            ("use web::Path;\n", None),
            (
                "use std::fmt;\n\nuse web::{Json};\n",
                Some("use std::fmt;\n\nuse web::{Path, Json};\n"),
            ),
            (
                "use std::fmt;\n\nuse axum::Router;\n",
                Some("use std::fmt;\n\nuse web::Path;\nuse axum::Router;\n"),
            ),
            // Named in the code, but not imported.
            (
                "use axum::Router;\n\nfn f(path: web::Path) {}\n",
                Some("use web::Path;\nuse axum::Router;\n\nfn f(path: web::Path) {}\n"),
            ),
        ] {
            let project = Fixture::new();
            project.write("known.rs", text);
            let mut plan = Plan::new(&project.0, Names::default());
            plan.import("known.rs", "web", "Path").expect("Rust code");
            let left = plan.read("known.rs").expect("read").clone();
            assert_eq!(left, imported.unwrap_or(text));
            assert_eq!(plan.by_hand, [""; 0]);
        }
        let project = Fixture::new();
        project.write("known.rs", "fn a() {}\n");
        let mut plan = Plan::new(&project.0, Names::default());
        plan.import("known.rs", "web", "Path").expect("Rust code");
        assert_eq!(plan.by_hand, ["in known.rs, `use web::Path;`"]);
    }
}
