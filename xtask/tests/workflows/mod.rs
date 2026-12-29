//! What the tests of the workflows share: the text of each one, and how they
//! read it, line by line, as this repository writes its YAML.

use std::{collections::BTreeMap, fs};

use checks::workspace_root;

/// The name and the text of each workflow. A project that is checked elsewhere
/// has none.
pub fn workflows() -> BTreeMap<String, String> {
    let Ok(files) = fs::read_dir(workspace_root().join(".github/workflows")) else {
        return BTreeMap::new();
    };
    files
        .map(|file| file.expect("a file").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|kind| kind == "yml" || kind == "yaml")
        })
        .map(|path| {
            let name = path.file_name().expect("a name").to_string_lossy();
            let text = fs::read_to_string(&path).expect("a workflow");
            (name.into_owned(), text)
        })
        .collect()
}

/// The column, the key and the value of `line`, if it holds a key: past the
/// `- ` of a step, and without quotes.
pub fn entry(line: &str) -> Option<(usize, &str, &str)> {
    let text = line.trim_start();
    let (dash, text) = text.strip_prefix("- ").map_or((0, text), |text| (2, text));
    let (key, value) = text.split_once(':').filter(|_| !text.starts_with('#'))?;
    let quotes = ['"', '\'', ' '];
    Some((
        indentation(line) + dash,
        key.trim_matches(quotes),
        value.trim_matches(quotes),
    ))
}

/// The lines below line `at` that are indented further, without the
/// indentation of the first.
pub fn block(lines: &[&str], at: usize) -> String {
    let indented = lines.get(at + 1).map_or(0, |line| indentation(line));
    lines[at + 1..]
        .iter()
        .take_while(|line| line.trim().is_empty() || indentation(line) > indentation(lines[at]))
        .map(|line| line.get(indented..).unwrap_or_default().to_owned() + "\n")
        .collect()
}

/// How many blanks `line` starts with.
pub fn indentation(line: &str) -> usize {
    line.len() - line.trim_start().len()
}
