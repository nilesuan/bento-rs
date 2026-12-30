//! Changes what some tables of a manifest say, and nothing else of its text:
//! a project's comments, its order and its spaces stay.
//!
//! TOML can write a table in more ways than this knows how to change. So this
//! reads what came of its edits, and gives nothing where that says anything
//! else than it should.

use std::{collections::BTreeMap, ops::Range};

use toml_edit::{Document, Item, TableLike, Value};

use crate::manifest::at;

/// What a table says: each key with its value, as the text has it.
pub type Said = Vec<(String, String)>;

/// A table that is to say something else.
pub struct Change<'a> {
    /// The keys that lead to it.
    pub keys: Vec<&'a str>,
    /// What it is to say of `about`, and all that it is to.
    pub said: &'a Said,
    pub about: &'a [&'a str],
}

/// `text` with each of `changes` made, which are of different tables, if this
/// knows how to make them and nothing else.
pub fn changed(text: &str, changes: &[Change]) -> Option<String> {
    let document = Document::parse(text).ok()?;
    let root = document.as_table();
    let mut edits = Vec::new();
    let mut expected = all(root, text);
    for change in changes {
        let (key, above) = change.keys.split_last()?;
        let table = at(root, above)?.get(key)?;
        edits.extend(change.edits(table, text)?);
        change.expect(table, &mut expected);
    }

    edits.sort_by_key(|(range, _)| (range.start, range.end));
    let mut out = String::with_capacity(text.len());
    let mut done = 0;
    for (range, new) in edits {
        // None where two of them are of one place.
        out.push_str(text.get(done..range.start)?);
        out.push_str(&new);
        done = range.end;
    }
    out.push_str(&text[done..]);
    let document = Document::parse(out.as_str()).ok()?;
    (all(document.as_table(), &out) == expected).then_some(out)
}

/// All that `root`, a manifest whose text is `text`, says: each value as it is
/// written there, by the keys that lead to it. Each table is there too, with
/// no value.
fn all(root: &dyn TableLike, text: &str) -> BTreeMap<Vec<String>, String> {
    let mut all = BTreeMap::new();
    let mut tables = vec![(Vec::new(), root)];
    while let Some((above, table)) = tables.pop() {
        for (key, item) in table.iter() {
            let keys = below(&above, key);
            let mut value = item.as_value().and_then(Value::span);
            if let Some(table) = item.as_table_like() {
                tables.push((keys.clone(), table));
                value = None;
            }
            for (nth, table) in item.as_array_of_tables().into_iter().flatten().enumerate() {
                tables.push((below(&keys, &nth.to_string()), table));
            }
            let value = value.map_or("", |span| &text[span]);
            all.insert(keys, value.to_owned());
        }
    }
    all
}

fn below(keys: &[String], key: &str) -> Vec<String> {
    [keys, &[key.to_owned()]].concat()
}

impl Change<'_> {
    /// The version, if the table is to say nothing else: `it = "1.0"` is one
    /// that does.
    fn version(&self) -> Option<&str> {
        match self.said.as_slice() {
            [(key, version)] if key == "version" => Some(version),
            _ => None,
        }
    }

    /// The table that says what it is to, and nothing else.
    fn whole(&self) -> String {
        if let Some(version) = self.version() {
            return version.to_owned();
        }
        let said = self.said.iter();
        let said: Vec<String> = said
            .map(|(key, value)| format!("{key} = {value}"))
            .collect();
        format!("{{ {} }}", said.join(", "))
    }

    /// Notes in `all`, what the manifest says, what `table` is to say.
    fn expect(&self, table: &Item, all: &mut BTreeMap<Vec<String>, String>) {
        let keys: Vec<String> = self.keys.iter().map(|&key| key.to_owned()).collect();
        if let Some(version) = self.version().filter(|_| table.is_str()) {
            all.insert(keys, version.to_owned());
            return;
        }
        for key in self.about {
            all.remove(&below(&keys, key));
        }
        for (key, value) in self.said {
            all.insert(below(&keys, key), value.clone());
        }
        all.insert(keys, String::new());
    }

    /// What changes in `text`, the manifest's, and where, for `table` to say
    /// what it is to.
    ///
    /// A key that comes takes the place of one that goes. What is left of
    /// those that come goes after another, and what is left of the others
    /// goes with its line, or with its comma.
    fn edits(&self, table: &Item, text: &str) -> Option<Vec<(Range<usize>, String)>> {
        if table.is_str() {
            return Some(vec![(table.span()?, self.whole())]);
        }
        let entry = table.as_table_like()?;
        let pairs = pairs(entry)?;
        let is_said = |name: &str| self.said.iter().any(|(key, _)| key == name);
        let stays = pairs.iter().find(|(name, _)| is_said(name));
        let mut last = stays.map(|(_, pair)| pair);
        let gone = pairs.iter().filter(|(name, _)| self.about.contains(name));
        let mut gone = gone
            .filter(|(name, _)| !is_said(name))
            .map(|(_, pair)| pair);

        let mut edits = Vec::new();
        let mut more = String::new();
        for (key, value) in self.said {
            if let Some(was) = entry.get(key) {
                edits.push((was.span()?, value.clone()));
            } else if let Some(pair) = gone.next() {
                edits.push((pair.clone(), format!("{key} = {value}")));
                last = Some(pair);
            } else {
                more += &format!("{}{key} = {value}", apart(table, last?, text));
            }
        }
        if !more.is_empty() {
            let end = match table.is_inline_table() {
                true => last?.end,
                false => with_a_comment(text, last?.end),
            };
            edits.push((end..end, more));
        }
        let mut away: Vec<Range<usize>> = Vec::new();
        for pair in gone {
            // Together with the one before it, if that goes too.
            let before = away.pop_if(|before| before.end == pair.start);
            let start = before.map_or(pair.start, |before| before.start);
            away.push(without(table, start..pair.end, text));
        }
        edits.extend(away.into_iter().map(|range| (range, String::new())));
        Some(edits)
    }
}

/// The names of what `table` holds, each with where it is in the text, from
/// its key to the end of its value, in that order.
fn pairs(table: &dyn TableLike) -> Option<Vec<(&str, Range<usize>)>> {
    let mut pairs = table
        .iter()
        .map(|(name, _)| {
            let (key, value) = table.get_key_value(name)?;
            Some((name, key.span()?.start..value.span()?.end))
        })
        .collect::<Option<Vec<_>>>()?;
    pairs.sort_by_key(|(_, range)| range.start);
    Some(pairs)
}

/// What of `text` goes with `pair`, a key of `table` and its value: its line,
/// or in braces the comma after it, or before it where it is the last there.
fn without(table: &Item, pair: Range<usize>, text: &str) -> Range<usize> {
    if !table.is_inline_table() {
        let end = text[pair.end..].find('\n');
        return start_of_line(text, pair.start)..end.map_or(text.len(), |at| pair.end + at + 1);
    }
    if let Some(after) = text[pair.end..].trim_start().strip_prefix(',') {
        let comma = text.len() - after.len();
        let next = text[with_a_comment(text, comma)..].trim_start();
        return pair.start..text.len() - next.len();
    }
    let before = text[..pair.start].trim_end().strip_suffix(',');
    before.map_or(pair.start, str::len)..pair.end
}

/// What is between `pair`, a key of `table` and its value, and one more that
/// is put after it: with the indent of its line, and with the names of the
/// tables that the key says it is in, if it does.
fn apart(table: &Item, pair: &Range<usize>, text: &str) -> String {
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let before = &text[start_of_line(text, pair.start)..pair.start];
    let spaces = &before[before.trim_end().len()..];
    match table.is_inline_table() {
        true if spaces.len() < before.len() => format!(",{spaces}"),
        true => format!(",{end}{spaces}"),
        false => format!("{end}{before}"),
    }
}

/// Where the line of `text` starts that has what is `at`.
fn start_of_line(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |end| end + 1)
}

/// The end of what `text` says on the line of a value that ends at `end`:
/// after the comment there, if there is one.
fn with_a_comment(text: &str, end: usize) -> usize {
    let rest = text[end..].lines().next().unwrap_or_default();
    if rest.trim_start().starts_with('#') {
        end + rest.len()
    } else {
        end
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABOUT: [&str; 5] = ["git", "tag", "rev", "path", "version"];

    /// `text` with the table that `keys` lead to saying `said`, `key = value`
    /// each, and nothing else of [`ABOUT`].
    fn with(text: &str, keys: &[&str], said: &[&str]) -> Option<String> {
        let pairs = said.iter().map(|it| it.split_once(" = ").expect("a pair"));
        let said = pairs.map(|(key, value)| (key.to_owned(), value.to_owned()));
        let change = Change {
            keys: keys.to_vec(),
            said: &said.collect(),
            about: &ABOUT,
        };
        changed(text, &[change])
    }

    /// From a commit to a tag, however the project wrote it.
    #[test]
    fn a_key_that_comes_takes_the_place_of_one_that_goes() {
        for text in [
            "[d]\nit = { git = \"x\", $, features = [\"a\"] } # Why.\nuuid = \"1\"\n",
            "[d]\nit={git=\"x\",$}\n",
            "[d.it]\n# Ours.\n$ # The fix.\ngit = \"x\"\n\n[profile.dev]\n",
            "[d]\r\n  it.git = \"x\"\r\n  uuid = \"1\"\r\n  it.$ # The fix.\r\n",
            "d = { it.git = \"x\", uuid = \"1\", it.$ }\n",
            "[d]\nit = {\n  # The fix,\n  $, # of May\n  # and ours, {\n  git = \"x\",\n}\n",
        ] {
            let [before, after] = ["rev = \"0a\"", "tag = \"v2\""].map(|it| text.replace('$', it));
            let tagged = with(&before, &["d", "it"], &["git = \"x\"", "tag = \"v2\""]);
            assert_eq!(tagged, Some(after));
        }
    }

    #[test]
    fn a_key_goes_with_its_line_or_its_comma() {
        for (before, after) in [
            (
                "[r]\nrev = \"0a\" # Of March.\n# Ours.\nrelease = \"1\" # Of May.\nof = {}\n",
                "[r]\n# Ours.\nrelease = \"1\" # Of May.\nof = {}\n",
            ),
            (
                "[r]\r\nrelease = \"1\"\r\n# The fix.\r\nrev = \"0a\" # Of March.\r\nof = {}",
                "[r]\r\nrelease = \"1\"\r\n# The fix.\r\nof = {}",
            ),
            (
                "[r]\nrelease = \"1\"\nrev = \"0a\"",
                "[r]\nrelease = \"1\"\n",
            ),
            (
                "  r.release = \"1\"\n  other.of = 1\n  r.rev = \"0a\"\n",
                "  r.release = \"1\"\n  other.of = 1\n",
            ),
            (
                "r = { rev = \"0a\", release = \"1\" }\n",
                "r = { release = \"1\" }\n",
            ),
            (
                "r = { release = \"1\", rev = \"0a\" }\n",
                "r = { release = \"1\" }\n",
            ),
            // Two of them, one after the other.
            (
                "[r]\nrev = \"0a\"\npath = \"../it\"\nrelease = \"1\"\n",
                "[r]\nrelease = \"1\"\n",
            ),
            (
                "r = { release = \"1\", rev = \"0a\", path = \"../it\" }\n",
                "r = { release = \"1\" }\n",
            ),
            (
                "r = {\n  release = \"1\", # Ours.\n  rev = \"0a\", # The fix.\n  # What\n  of = {},\n}\n",
                "r = {\n  release = \"1\", # Ours.\n  # What\n  of = {},\n}\n",
            ),
        ] {
            assert_eq!(
                with(before, &["r"], &["release = \"1\""]).as_deref(),
                Some(after)
            );
        }
    }

    #[test]
    fn a_key_that_takes_no_place_is_put_after_another() {
        for (before, after) in [
            (
                "[r]\nof = {}\nrelease = \"1\" # Of May.\n",
                "[r]\nof = {}\nrelease = \"2\" # Of May.\nrev = \"0a\"\n",
            ),
            (
                "[a]\r\n\tr.release = \"1\"\r\n\tb.of = 1\r\n",
                "[a]\r\n\tr.release = \"2\"\r\n\tr.rev = \"0a\"\r\n\tb.of = 1\r\n",
            ),
            (
                "[a]\nr = { release = \"1\", of = {} }\n",
                "[a]\nr = { release = \"2\", rev = \"0a\", of = {} }\n",
            ),
            (
                "[a]\nr = {\n  release = \"1\" # Ours\n}\n",
                "[a]\nr = {\n  release = \"2\",\n  rev = \"0a\" # Ours\n}\n",
            ),
        ] {
            let keys: &[&str] = if before.starts_with("[r]") {
                &["r"]
            } else {
                &["a", "r"]
            };
            let said = ["release = \"2\"", "rev = \"0a\""];
            assert_eq!(with(before, keys, &said).as_deref(), Some(after));
        }
        // Two for one.
        assert_eq!(
            with(
                "it = { path = \"../it\", a = 1 }",
                &["it"],
                &["git = \"x\"", "tag = \"2\""]
            ),
            Some("it = { git = \"x\", tag = \"2\", a = 1 }".to_owned())
        );
    }

    #[test]
    fn a_version_alone_is_a_table_too() {
        let said = |said| with("it = \"1\" # Why.\n", &["it"], said);
        assert_eq!(
            said(&["version = \"2\""]),
            Some("it = \"2\" # Why.\n".to_owned())
        );
        assert_eq!(
            said(&["git = \"x\"", "tag = \"2\""]),
            Some("it = { git = \"x\", tag = \"2\" } # Why.\n".to_owned())
        );
        // Nothing else has a short form.
        assert_eq!(
            said(&["path = \"../it\""]),
            Some("it = { path = \"../it\" } # Why.\n".to_owned())
        );
    }

    #[test]
    fn what_it_cannot_change_alone_it_leaves_to_a_person() {
        for text in [
            // Its key would be in the table around it.
            "a = { r.release = \"1\", b = 2 }\n",
            // The comma of a comment, before the last one.
            "a.r = { release = \"1\", path = \"x\", # Ours,\n  version = \"3\" }\n",
        ] {
            assert_eq!(
                with(text, &["a", "r"], &["release = \"2\"", "rev = \"0a\""]),
                None
            );
        }
    }

    #[test]
    fn all_that_a_manifest_says() {
        let text = "a = 1\n[b]\nc.d = [\n 1,\n]\ne = { f = \"x\" }\n[[g]]\nh = 1\n[[g]]\n[i]\n";
        let document = Document::parse(text).expect("TOML");
        let all = all(document.as_table(), text);
        let said: Vec<(String, &str)> = all
            .iter()
            .map(|(keys, value)| (keys.join("."), value.as_str()))
            .collect();
        let expected = [
            ("a", "1"),
            ("b", ""),
            ("b.c", ""),
            ("b.c.d", "[\n 1,\n]"),
            ("b.e", ""),
            ("b.e.f", "\"x\""),
            ("g", ""),
            ("g.0.h", "1"),
            ("i", ""),
        ];
        assert_eq!(said, expected.map(|(keys, value)| (keys.to_owned(), value)));
    }
}
