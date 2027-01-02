//! What `cargo xtask new-module` and `cargo xtask new-use-case` share: the
//! names that go in place of those in the [`templates`](crate::templates),
//! and the additions to files that are there already.
//!
//! A template is code as this repository writes it, for a module called
//! `warehouse` that keeps tiny widgets. That is two words, so that each way
//! of writing them (`tiny_widget`, `TinyWidget`, `tiny-widget`) differs, and
//! a name written the same way can take its place. A file's own path is
//! written with them too, and ends in `.tmpl`, so that nothing else reads a
//! template as code.
//!
//! An addition goes where a text of the file says, inside the brackets that
//! the text opens. The text is looked for in the file's tokens, so one in a
//! comment is passed over, and brackets close where the compiler closes
//! them. In a manifest it goes in a table, or a list, by its lines.
//! Everything is worked out before anything is written.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    ops::Range,
    path::{Path, PathBuf},
};

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::UseTree;

use crate::{architecture, documents::linked};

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
    /// The module's name alone, whatever it keeps.
    pub fn of_module(module: &Name) -> Self {
        let warehouse = Name::snake("warehouse").expect("lower-case words");
        Self::default().with(&warehouse, module)
    }

    /// The names that every template has a stand-in for: the module's, and
    /// the entity's, of which the module keeps many.
    pub fn of(module: &Name, entity: &Name) -> Self {
        let tiny_widget = Name::snake("tiny_widget").expect("lower-case words");
        Self::of_module(module).with_noun(&tiny_widget, entity)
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
    /// With the file's `mod …;` lines, last, or where it has none, above its
    /// first import.
    Mods,
    /// At the end of the file, but above its tests.
    EndOfFile,
    /// In the table of a manifest that the first text is the header of, or in
    /// the list that it opens, whose entries have a line each: below the last
    /// line that holds the second text, or first where none does.
    Manifest(&'static str, &'static str),
    /// Each line above the first that comes after it, in a file of lines in
    /// order.
    InOrder,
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

/// Where a line goes in `manifest`: in the table that the line `opening` is
/// the header of, or in the list that it opens, below the last line that
/// holds `holding`, or first where none does. `None` where no line is
/// `opening`.
fn in_manifest(manifest: &str, opening: &str, holding: &str) -> Option<usize> {
    let closing = if opening.starts_with('[') { '[' } else { ']' };
    let mut lines = manifest.split_inclusive('\n').scan(0, |end, line| {
        *end += line.len();
        Some((*end, line.trim_end()))
    });
    let (first, _) = lines.find(|(_, line)| *line == opening)?;
    let below = lines
        .take_while(|(_, line)| !line.trim_start().starts_with(closing))
        .filter(|(_, line)| line.contains(holding))
        .last();
    Some(below.map_or(first, |(end, _)| end))
}

/// `text`, whose lines are in order, with each of `added` in its place.
fn in_order(text: &str, added: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    for line in added.lines() {
        let after = lines.iter().position(|other| *other > line);
        lines.insert(after.unwrap_or(lines.len()), line);
    }
    lines.join("\n") + "\n"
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
    if at == At::InOrder {
        return Ok(Some(in_order(text, addition)));
    }
    if let At::Manifest(opening, holding) = at {
        let place = in_manifest(text, opening, &names.fill(holding));
        return Ok(place.map(|place| insert(place, &lines)));
    }
    if at == At::Mods {
        return Ok(match add(text, At::After(&[], "mod "), addition, names)? {
            Some(with_it) => Some(with_it),
            // A paragraph of its own.
            None => add(text, At::Above(&["use "]), &lines, names)?,
        });
    }
    let code = Code::read(text)?;
    Ok(match at {
        At::Manifest(..) | At::Mods | At::InOrder => None,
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

/// The imports of `code` itself, not those of a module or a function in it.
fn imports(code: &syn::File) -> impl Iterator<Item = &syn::ItemUse> {
    code.items.iter().filter_map(|item| match item {
        syn::Item::Use(import) => Some(import),
        _ => None,
    })
}

/// The path of what `tree`, an import's, brings in as `name`, such as
/// `web::Path`.
fn brought_in(tree: &UseTree, name: &str) -> Option<String> {
    match tree {
        UseTree::Path(path) => {
            brought_in(&path.tree, name).map(|rest| format!("{}::{rest}", path.ident))
        }
        UseTree::Name(item) => (item.ident == name).then(|| name.to_owned()),
        UseTree::Rename(item) => (item.rename == name).then(|| item.ident.to_string()),
        UseTree::Glob(_) => None,
        UseTree::Group(group) => group.items.iter().find_map(|tree| brought_in(tree, name)),
    }
}

/// Where `code` can import `name` of `from`, a crate or a module of one, and
/// what to write there: in the list of what it imports from there already, or
/// above its first import that is not the standard library's, which are kept
/// apart.
fn import_of(code: &syn::File, from: &str, name: &str) -> Option<(usize, String)> {
    // Not next to one that only some builds have, or that is there for others.
    let plain = || {
        imports(code).filter(|import| {
            import.attrs.is_empty() && matches!(import.vis, syn::Visibility::Inherited)
        })
    };
    let list = plain().find_map(|import| {
        let mut tree = &import.tree;
        for part in from.split("::") {
            match tree {
                UseTree::Path(path) if path.ident == part => tree = &path.tree,
                _ => return None,
            }
        }
        match tree {
            UseTree::Group(list) => Some(list.brace_token.span.open().byte_range().end),
            _ => None,
        }
    });
    if let Some(list) = list {
        return Some((list, format!("{name}, ")));
    }
    let first = plain().find(|import| match &import.tree {
        UseTree::Path(path) => !["std", "core", "alloc"].iter().any(|std| path.ident == std),
        _ => true,
    })?;
    let place = first.use_token.span.byte_range().start;
    Some((place, format!("use {from}::{name};\n")))
}

/// A file to write: its whole text, and the text that it had before, unless
/// it is new.
struct Planned {
    text: String,
    before: Option<String>,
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

    /// Adds a new file: a template's path and text, filled in, with a link
    /// for each of Bento's documents that it names and the project lacks.
    pub fn create(&mut self, path: &str, template: &str) -> Result<(), String> {
        let path = PathBuf::from(self.fill(path));
        if self.files.contains_key(&path) || self.root.join(&path).exists() {
            return Err(format!("{} is there already", path.display()));
        }
        let text = linked(self.root, &self.fill(template));
        self.files.insert(path, Planned { text, before: None });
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
                let before = Some(text.clone());
                unknown.insert(Planned { text, before })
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

    /// Imports `name` of `from`, a crate or a module of one, into the Rust
    /// file at `path`, unless the file imports it already. It refuses a file
    /// that imports something else as `name`, which the plan's code would then
    /// mean, or that imports it for some builds, such as the tests'.
    pub fn import(&mut self, path: &str, from: &str, name: &str) -> Result<(), String> {
        let file = self.fill(path);
        let text = self.read(path)?;
        let code =
            syn::parse_file(text).map_err(|err| format!("{file} is not Rust code: {err}"))?;
        let wanted = format!("{from}::{name}");
        let known = imports(&code).find_map(|import| {
            let known = brought_in(&import.tree, name)?;
            let sometimes = import.attrs.iter().any(|attr| attr.path().is_ident("cfg"));
            Some((known, sometimes))
        });
        match known {
            Some((known, true)) => {
                return Err(format!("{file} imports `{known}` in some builds only"));
            }
            Some((known, false)) if known == wanted => {}
            Some((known, false)) => {
                return Err(format!(
                    "{file} imports `{known}`, so `{name}` would mean two things there"
                ));
            }
            None => match import_of(&code, from, name) {
                Some((place, import)) => text.insert_str(place, &import),
                None => self.by_hand.push(format!("in {file}, `use {wanted};`")),
            },
        }
        Ok(())
    }

    /// Writes every file, a new one never over what someone else has written
    /// since. The new ones go first: Cargo reads no workspace whose manifest
    /// names a crate that is not there. If one cannot be written, those before
    /// it are taken back.
    pub fn write(self) -> Result<Written, String> {
        let mut files: Vec<(PathBuf, Planned)> = self
            .files
            .into_iter()
            .filter(|(_, file)| file.before.as_ref() != Some(&file.text))
            .collect();
        files.sort_by_key(|(_, file)| file.before.is_some());

        let mut written = Written {
            new: Vec::new(),
            changed: Vec::new(),
            by_hand: self.by_hand,
        };
        let mut undo = Vec::new();
        for (path, file) in files {
            let kind = match file.before {
                Some(_) => &mut written.changed,
                None => &mut written.new,
            };
            if let Err(err) = put(&self.root.join(&path), file, &mut undo) {
                let state = take_back(undo);
                return Err(format!(
                    "could not write {}: {err}. {state}",
                    path.display()
                ));
            }
            kind.push(path);
        }
        Ok(written)
    }
}

/// Takes back one step of a write.
type Undo = Box<dyn FnOnce() -> io::Result<()>>;

/// Takes back every step, the last one first, and says what that leaves.
fn take_back(steps: Vec<Undo>) -> &'static str {
    let undone = steps.into_iter().rev().map(|step| step());
    if undone.filter(Result::is_err).count() == 0 {
        "The project is as it was."
    } else {
        "What was written before it could not all be taken back: see `git status`."
    }
}

/// Writes `file` at `path`, and adds to `undo` what takes each step back.
fn put(path: &Path, file: Planned, undo: &mut Vec<Undo>) -> io::Result<()> {
    let missing = |folder: &&Path| !folder.exists();
    let mut folders: Vec<_> = path.ancestors().skip(1).take_while(missing).collect();
    while let Some(folder) = folders.pop() {
        fs::create_dir(folder)?;
        let folder = folder.to_owned();
        undo.push(Box::new(move || fs::remove_dir(folder)));
    }
    let at = path.to_owned();
    let mut open = match file.before {
        Some(before) => {
            let open = fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(path)?;
            undo.push(Box::new(move || fs::write(at, before)));
            open
        }
        None => {
            let open = fs::File::create_new(path)?;
            undo.push(Box::new(move || fs::remove_file(at)));
            open
        }
    };
    open.write_all(file.text.as_bytes())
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
            Self::Mods => write!(f, "with its other modules, above its imports"),
            Self::EndOfFile => write!(f, "at the end"),
            Self::Manifest(opening, holding) => write!(
                f,
                "in `{opening}`, below the last line with `{}`, if there is one",
                holding.trim()
            ),
            Self::InOrder => write!(f, "among its lines, in order"),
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
/// A project may have a `warehouse`: only the lines that its own files do not
/// have count.
#[cfg(test)]
pub(crate) fn stand_in_left(copy: &crate::Fixture, written: &Written) -> Option<String> {
    let stand_ins = ["warehouse", "tiny", "buff", "<tests>", "<row-id>"];
    written.new.iter().chain(&written.changed).find_map(|path| {
        let known = fs::read_to_string(crate::workspace_root().join(path)).unwrap_or_default();
        let known: BTreeSet<&str> = known.lines().collect();
        let text = copy.read(path);
        let line = text.lines().find(|line| {
            let written = line.to_lowercase();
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
    /// filled with.
    fn names(module: &str, entity: &str) -> Names {
        Names::of(&name(module), &name(entity))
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
            ("urn:bento::warehouse:é", "urn:bento::billing:é"),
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

    /// The program's list of its modules, which starts empty in a project
    /// that has removed the example.
    #[test]
    fn a_module_goes_below_the_files_others_or_above_its_imports() {
        for (text, with_it) in [
            (
                "//! The modules.\n\nmod a;\nmod b;\n\nuse c::D;\n",
                "//! The modules.\n\nmod a;\nmod b;\nmod z;\n\nuse c::D;\n",
            ),
            (
                "//! The modules.\n\n// Why c.\nuse c::D;\nuse e::F;\n",
                "//! The modules.\n\nmod z;\n\n// Why c.\nuse c::D;\nuse e::F;\n",
            ),
        ] {
            assert_eq!(added(text, At::Mods, "mod z;").as_deref(), Some(with_it));
        }
        assert_eq!(added("fn f() {}\n", At::Mods, "mod z;"), None);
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
    fn an_addition_to_lines_in_order_keeps_them_so() {
        let lines = "GET /b 3\nquery b 3";
        for (text, with_it) in [
            ("# Why.\n", "# Why.\nGET /b 3\nquery b 3\n"),
            (
                "# Why.\nGET /a 3\nGET /c 2\nquery c 2\n",
                "# Why.\nGET /a 3\nGET /b 3\nGET /c 2\nquery b 3\nquery c 2\n",
            ),
        ] {
            assert_eq!(added(text, At::InOrder, lines).as_deref(), Some(with_it));
        }
    }

    /// A line of another table, such as one that patches a dependency, may
    /// hold the text too.
    #[test]
    fn an_addition_to_a_manifest_goes_in_its_table_or_its_list() {
        let text =
            "members = [\n    \"m/a\",\n    \"x\",\n]\n\n[a]\nb = 1\nc = 1\nd = 2\n\n[e]\nf = 1\n";
        let mut with_it = Vec::new();
        for (opening, holding, line) in [
            ("[a]", " = 1", "z = 1"),
            // First in it, where no line of its own holds the text.
            ("[a]", " = 3", "z = 1"),
            ("[e]", " = 2", "z = 1"),
            ("members = [", "\"m/", "    \"m/z\","),
            ("members = [", "\"n/", "    \"m/z\","),
        ] {
            with_it.push(added(text, At::Manifest(opening, holding), line));
        }
        assert_eq!(
            with_it,
            [
                text.replace("c = 1\n", "c = 1\nz = 1\n"),
                text.replace("[a]\n", "[a]\nz = 1\n"),
                text.replace("[e]\n", "[e]\nz = 1\n"),
                text.replace("    \"m/a\",\n", "    \"m/a\",\n    \"m/z\",\n"),
                text.replace("[\n    \"m/a", "[\n    \"m/z\",\n    \"m/a"),
            ]
            .map(Some)
        );
        // However far in the end of the list, or the next table, starts.
        let indented = text.replace("\n]", "\n  ]").replace("[e]", "  [e]");
        for (opening, holding, line) in [
            ("[a]", " = 1", "z = 1"),
            ("members = [", " = 1", "    \"m/z\","),
        ] {
            assert_eq!(
                added(&indented, At::Manifest(opening, holding), line),
                added(text, At::Manifest(opening, holding), line)
                    .map(|added| added.replace("\n]", "\n  ]").replace("[e]", "  [e]"))
            );
        }
        for gone in ["[g]", "exclude = ["] {
            assert_eq!(added(text, At::Manifest(gone, " = 1"), "z = 1"), None);
        }
    }

    #[test]
    fn a_plan_writes_nothing_until_it_is_whole_and_never_over_a_new_file() {
        let project = Fixture::new();
        project.write("known.rs", "mod a;\n");
        project.write("read.rs", "mod b;\n");
        let text = |path: &str| fs::read_to_string(project.0.join(path)).ok();
        let mut plan = Plan::new(&project.0, Names::default());

        plan.create("deep/new.rs", "fn new() {}\n")
            .expect("it is new");
        plan.read("read.rs").expect("it is there");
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
    }

    /// Someone may write a file, or take one away, after the plan is made.
    #[test]
    fn a_plan_that_cannot_be_written_whole_leaves_the_project_as_it_was() {
        let project = Fixture::new();
        project.write("known.rs", "mod a;\n");
        project.write("old/last.rs", "mod a;\n");
        let plan = || {
            let mut plan = Plan::new(&project.0, Names::default());
            for path in ["deep/down/new.rs", "late.rs", "old/new.rs"] {
                plan.create(path, "mine").expect("it is new");
            }
            for path in ["known.rs", "old/last.rs"] {
                plan.add(path, At::After(&[], "mod "), "mod new;")
                    .expect("Rust code");
            }
            plan
        };
        let read = |path: &str| fs::read_to_string(project.0.join(path)).ok();

        let late = plan();
        project.write("late.rs", "someone else's");
        // A file keeps its time until it is written.
        let long_ago = std::time::SystemTime::UNIX_EPOCH;
        fs::OpenOptions::new()
            .append(true)
            .open(project.0.join("known.rs"))
            .and_then(|known| known.set_modified(long_ago))
            .expect("set its time");
        let failed = late.write().expect_err("someone wrote it since");
        assert!(failed.starts_with("could not write late.rs: "), "{failed}");
        assert!(failed.ends_with(" The project is as it was."), "{failed}");
        assert_eq!(read("late.rs").as_deref(), Some("someone else's"));
        assert!(!project.0.join("deep").exists());
        let known = fs::metadata(project.0.join("known.rs")).and_then(|known| known.modified());
        assert_eq!(known.expect("its time"), long_ago, "the new ones go first");
        fs::remove_file(project.0.join("late.rs")).expect("remove");

        let late = plan();
        fs::remove_file(project.0.join("old/last.rs")).expect("remove");
        let failed = late.write().expect_err("someone took it away since");
        assert!(
            failed.starts_with("could not write old/last.rs: "),
            "{failed}"
        );
        assert_eq!(read("known.rs").as_deref(), Some("mod a;\n"));
        assert_eq!(
            [read("late.rs"), read("old/new.rs"), read("old/last.rs")],
            [const { None }; 3]
        );
        assert!(!project.0.join("deep").exists());
        assert!(project.0.join("old").exists());

        let failed = take_back(vec![
            Box::new(|| Err(io::Error::other("it is not there"))),
            Box::new(|| Ok(())),
        ]);
        assert!(failed.contains("could not all be taken back"), "{failed}");
    }

    /// A project may have moved what the additions go next to: it gets the
    /// rest, and is told what to add where.
    #[test]
    fn what_has_no_place_is_left_to_add_by_hand() {
        let project = Fixture::new();
        project.write(
            "known.rs",
            "const ROUTES: usize = 9;\nconst SIZE: usize = N;\n",
        );
        let names = names("billing", "invoice");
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
            (
                "use axum::Router;\nuse web::{Json};\n",
                Some("use axum::Router;\nuse web::{Path, Json};\n"),
            ),
            // Imported by another name.
            (
                "use web::Path as Id;\n",
                Some("use web::Path;\nuse web::Path as Id;\n"),
            ),
            // For others, for the tests alone, or by them.
            (
                "pub use web::{Json};\nuse axum::Router;\n",
                Some("pub use web::{Json};\nuse web::Path;\nuse axum::Router;\n"),
            ),
            (
                "#[cfg(test)]\nuse web::{Json};\nuse axum::Router;\n",
                Some("#[cfg(test)]\nuse web::{Json};\nuse web::Path;\nuse axum::Router;\n"),
            ),
            (
                "mod tests {\n    use web::{Json, Path};\n}\n\nuse axum::Router;\n",
                Some(
                    "mod tests {\n    use web::{Json, Path};\n}\n\nuse web::Path;\nuse axum::Router;\n",
                ),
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
    }

    #[test]
    fn a_name_is_imported_from_a_module_of_a_crate_too() {
        for (text, imported) in [
            ("use axum::{Router, http::StatusCode};\n", None),
            (
                "use axum::http::{Method};\n",
                Some("use axum::http::{StatusCode, Method};\n"),
            ),
            (
                "use axum::{Router};\n",
                Some("use axum::http::StatusCode;\nuse axum::{Router};\n"),
            ),
        ] {
            let project = Fixture::new();
            project.write("known.rs", text);
            let mut plan = Plan::new(&project.0, Names::default());
            plan.import("known.rs", "axum::http", "StatusCode")
                .expect("Rust code");
            let left = plan.read("known.rs").expect("read").clone();
            assert_eq!(left, imported.unwrap_or(text));
        }
    }

    #[test]
    fn a_name_that_a_file_imports_from_elsewhere_or_for_some_builds_is_refused() {
        for (text, why) in [
            (
                "use std::path::{self, Path};\n",
                "imports `std::path::Path`, so `Path` would mean two things there",
            ),
            (
                "use uuid::{Uuid as Path};\n",
                "imports `uuid::Uuid`, so `Path` would mean two things there",
            ),
            (
                "use web::old::Path;\nuse web::Json;\n",
                "imports `web::old::Path`, so `Path` would mean two things there",
            ),
            (
                "use web::Json;\n#[cfg(test)]\nuse web::Path;\n",
                "imports `web::Path` in some builds only",
            ),
        ] {
            let project = Fixture::new();
            project.write("known.rs", text);
            let mut plan = Plan::new(&project.0, Names::default());
            assert_eq!(
                plan.import("known.rs", "web", "Path"),
                Err(format!("known.rs {why}"))
            );
        }
    }

    #[test]
    fn a_name_that_has_no_place_is_left_to_import_by_hand() {
        let project = Fixture::new();
        project.write("modules/warehouses/rest.rs", "fn a() {}\n");
        let names = names("warehouses", "crate");
        let mut plan = Plan::new(&project.0, names);
        plan.import("modules/warehouse/rest.rs", "web", "Path")
            .expect("Rust code");
        assert_eq!(
            plan.by_hand,
            ["in modules/warehouses/rest.rs, `use web::Path;`"]
        );
    }
}
