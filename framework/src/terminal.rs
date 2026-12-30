//! What a command prints of a text that somebody else may have chosen, such
//! as the message of an exception that a trigger in the database raises. A
//! terminal obeys the control characters in what it shows: they can move up
//! a line, and write another over it.

/// `text` on one line, with each character that a terminal may obey, or does
/// not show, as Rust spells it: `\u{1b}`, or `\n` for the end of a line.
pub(crate) fn on_one_line(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' | '\'' | '\\' => plain.push(c),
            _ => plain.extend(c.escape_debug()),
        }
    }
    plain
}

/// `json`, which says the same, with each character of its texts that a
/// terminal may obey, or does not show, by its number: `\u009b`. `serde_json`
/// writes out only those below U+0020.
pub(crate) fn plain_json(json: &str) -> String {
    let mut plain = String::with_capacity(json.len());
    for c in json.chars() {
        if c != '\u{7f}' && (c.is_ascii() || c.escape_debug().eq([c])) {
            plain.push(c);
            continue;
        }
        for unit in c.encode_utf16(&mut [0; 2]) {
            plain.push_str(&format!("\\u{unit:04x}"));
        }
    }
    plain
}

/// `error` as `main` may print it, whole, on a terminal: each of its messages
/// [on one line](on_one_line). One that has nothing to spell out is returned
/// as it is, with its backtrace.
pub(crate) fn printable(error: anyhow::Error) -> anyhow::Error {
    let messages: Vec<String> = error.chain().map(ToString::to_string).collect();
    let plain: Vec<String> = messages.iter().map(|said| on_one_line(said)).collect();
    if plain == messages {
        return error;
    }
    let mut causes = plain.into_iter().rev();
    let first = causes.next().unwrap_or_default();
    causes.fold(anyhow::Error::msg(first), anyhow::Error::context)
}

#[cfg(test)]
mod tests {
    use anyhow::{Context as _, anyhow};
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn what_a_terminal_would_obey_is_spelt_out_and_the_rest_is_as_it_was() {
        for (text, printed) in [
            (
                "Zoë's \"policy\" is C:\\not \u{65e5}",
                "Zoë's \"policy\" is C:\\not \u{65e5}",
            ),
            ("a\u{1b}[1A\u{1b}[2Kb", "a\\u{1b}[1A\\u{1b}[2Kb"),
            ("one\r\ntwo\tthree\u{7f}", "one\\r\\ntwo\\tthree\\u{7f}"),
            // The same as `ESC[`, in one character, and one that turns the
            // order of what follows around.
            ("a\u{9b}2Jb\u{202e}c", "a\\u{9b}2Jb\\u{202e}c"),
        ] {
            assert_eq!(on_one_line(text), printed);
        }
    }

    #[test]
    fn json_says_the_same_with_nothing_in_it_that_a_terminal_would_obey() {
        // The last is in no font, and takes two of UTF-16's units.
        let job = json!({ "error": "Zoë\u{1b}[2J \"\\\n \u{7f}\u{9b}2J\u{e0001}" });
        let json = serde_json::to_string_pretty(&job).expect("JSON");
        let plain = plain_json(&json);
        assert_eq!(
            plain,
            "{\n  \"error\": \"Zoë\\u001b[2J \\\"\\\\\\n \\u007f\\u009b2J\\udb40\\udc01\"\n}"
        );
        let said: Value = serde_json::from_str(&plain).expect("JSON");
        assert_eq!(said, job);
    }

    /// `main` prints an error as its `Debug` is.
    #[test]
    fn an_error_is_printed_as_before_and_each_of_its_messages_is_one_line() {
        let failed = |raised: &'static str| -> anyhow::Error {
            let error = Err::<(), _>(anyhow!(raised)).context("internal: internal error");
            error.context("clearing it").expect_err("it failed")
        };
        assert_eq!(
            format!(
                "{:?}",
                printable(failed("no\n\u{1b}[2Jaccess: all is well"))
            ),
            "clearing it\n\nCaused by:\n    0: internal: internal error\n    1: \
             no\\n\\u{1b}[2Jaccess: all is well"
        );
        let said = format!("{:?}", failed("as it is"));
        assert_eq!(format!("{:?}", printable(failed("as it is"))), said);
    }
}
