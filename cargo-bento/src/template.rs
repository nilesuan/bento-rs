//! What a file that is written by hand for projects may hold beside text:
//! blocks, which a project gets or not, and placeholders.
//!
//! A block stands between two marker lines, comments that hold nothing but
//! its condition: `# example:start` and `# example:end`, with `//` in place
//! of the `#`, or in `<!-- … -->`. The marker lines never reach a project.
//!
//! A placeholder is `{{word}}`, or `{{word argument}}`, in lower case with no
//! space after the braces: GitHub's own `${{ … }}` is none. Where a line holds
//! one and nothing else, and there is nothing to put in its place, the line
//! goes too.

/// `text` without its marker lines, and without each block whose condition
/// `holds` answers with `false`.
pub fn blocks(text: &str, holds: &dyn Fn(&str) -> Result<bool, String>) -> Result<String, String> {
    let mut open: Vec<(&str, bool)> = Vec::new();
    let mut kept = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        match marker(line) {
            Some((condition, true)) => open.push((condition, holds(condition)?)),
            Some((condition, false)) => {
                if open.pop().is_none_or(|(opened, _)| opened != condition) {
                    return Err(format!("`{condition}:end` ends no block"));
                }
            }
            None if open.iter().all(|(_, holds)| *holds) => kept.push_str(line),
            None => {}
        }
    }
    match open.last() {
        Some((condition, _)) => Err(format!(
            "`{condition}:start` starts a block that never ends"
        )),
        None => Ok(kept),
    }
}

/// The condition of the marker that `line` is, and whether a block starts
/// there.
fn marker(line: &str) -> Option<(&str, bool)> {
    let line = line.trim();
    let comment = line
        .strip_prefix("<!--")
        .and_then(|rest| rest.strip_suffix("-->"))
        .or_else(|| line.strip_prefix("//"))
        .or_else(|| line.strip_prefix('#'))?;
    let (condition, edge) = comment.trim().split_once(':')?;
    let starts = match edge {
        "start" => true,
        "end" => false,
        _ => return None,
    };
    let named = !condition.is_empty()
        && condition
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-');
    named.then_some((condition, starts))
}

/// `text` with what `value` gives for each placeholder's word and argument,
/// `""` where it has none.
pub fn fill(
    text: &str,
    value: &dyn Fn(&str, &str) -> Result<String, String>,
) -> Result<String, String> {
    let mut filled = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        let mut found = false;
        let mut out = String::new();
        while let Some((before, word, argument, after)) = placeholder(rest) {
            let value = value(word, argument)?;
            found |= !value.is_empty();
            out.push_str(before);
            out.push_str(&value);
            rest = after;
        }
        let one_and_nothing_else = rest.len() < line.len() && out.is_empty();
        if one_and_nothing_else && rest.trim().is_empty() && !found {
            continue;
        }
        filled.push_str(&out);
        filled.push_str(rest);
    }
    Ok(filled)
}

/// The first placeholder of `line`: what is before it, its word, its
/// argument, and what is after it.
fn placeholder(line: &str) -> Option<(&str, &str, &str, &str)> {
    let mut from = 0;
    loop {
        let open = from + line[from..].find("{{")?;
        let inside = &line[open + 2..];
        let close = inside.find("}}")?;
        let (inside, after) = (&inside[..close], &inside[close + 2..]);
        let (word, argument) = inside.split_once(' ').unwrap_or((inside, ""));
        let named = !word.is_empty()
            && word
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-');
        if named && !line[..open].ends_with(['$', '{']) {
            return Some((&line[..open], word, argument, after));
        }
        from = open + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(text: &str, example: bool) -> Result<String, String> {
        blocks(text, &|condition| match condition {
            "example" => Ok(example),
            "no-example" => Ok(!example),
            _ => Err(format!("no condition is called `{condition}`")),
        })
    }

    #[test]
    fn a_block_goes_with_its_condition_and_its_markers_always() {
        let yaml = "a: 1\n  # example:start\n  b: 2\n  # example:end\nc: 3\n";
        assert_eq!(kept(yaml, true).as_deref(), Ok("a: 1\n  b: 2\nc: 3\n"));
        assert_eq!(kept(yaml, false).as_deref(), Ok("a: 1\nc: 3\n"));

        let rust = "// example:start\nmod orders;\n// example:end\nfn main() {}\n";
        assert_eq!(kept(rust, false).as_deref(), Ok("fn main() {}\n"));

        let markdown = "<!-- no-example:start -->\nNone.\n<!-- no-example:end -->";
        assert_eq!(kept(markdown, true).as_deref(), Ok(""));
        assert_eq!(kept(markdown, false).as_deref(), Ok("None.\n"));
    }

    #[test]
    fn a_block_in_another_needs_both_conditions() {
        let text = "# example:start\none\n# no-example:start\ntwo\n# no-example:end\n\
                    three\n# example:end\n";
        assert_eq!(kept(text, true).as_deref(), Ok("one\nthree\n"));
        assert_eq!(kept(text, false).as_deref(), Ok(""));
    }

    #[test]
    fn a_comment_that_is_no_marker_stays() {
        for text in [
            "# example: start\n",
            "# such as example:start\n",
            "example:start\n",
            "# Example:start\n",
            "#[example]\n",
        ] {
            assert_eq!(kept(text, false).as_deref(), Ok(text));
        }
    }

    #[test]
    fn refuses_a_block_that_does_not_start_or_end_or_has_no_known_condition() {
        for (text, why) in [
            ("# example:end\n", "`example:end` ends no block"),
            (
                "# example:start\n",
                "`example:start` starts a block that never ends",
            ),
            (
                "# example:start\n# no-example:end\n",
                "`no-example:end` ends no block",
            ),
            ("# module:start\n", "no condition is called `module`"),
        ] {
            assert_eq!(kept(text, true), Err(why.to_owned()));
        }
    }

    fn filled(text: &str) -> Result<String, String> {
        fill(text, &|word, argument| match (word, argument) {
            ("name", "") => Ok("shop".to_owned()),
            ("nothing", "") => Ok(String::new()),
            ("crate", name) => Ok(format!("# Why.\n{name} = \"1\"")),
            _ => Err(format!("nothing is called `{word}`")),
        })
    }

    #[test]
    fn puts_in_each_value_and_leaves_what_is_githubs() {
        assert_eq!(
            filled("name: {{name}}, {{name}}-jobs\ntag: ${{ github.sha }}\n").as_deref(),
            Ok("name: shop, shop-jobs\ntag: ${{ github.sha }}\n")
        );
        assert_eq!(
            filled("{{crate uuid}}\nend").as_deref(),
            Ok("# Why.\nuuid = \"1\"\nend")
        );
        for untouched in [
            "${{name}}\n",
            "{{{name}}}\n",
            "{{ name }}\n",
            "{{name\n",
            "{{}}",
        ] {
            assert_eq!(filled(untouched).as_deref(), Ok(untouched));
        }
    }

    #[test]
    fn a_line_goes_with_a_value_that_is_empty_only_when_it_holds_nothing_else() {
        assert_eq!(
            filled("a\n{{nothing}}\nb [{{nothing}}]\n\n").as_deref(),
            Ok("a\nb []\n\n")
        );
    }

    #[test]
    fn refuses_a_word_that_stands_for_nothing() {
        assert_eq!(
            filled("{{nmae}}"),
            Err("nothing is called `nmae`".to_owned())
        );
    }
}
