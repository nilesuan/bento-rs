//! What a command reads from standard input: one line, such as an address,
//! which is never an argument. Every user of the machine can list those, and
//! the shell keeps them in its history.

use std::io::{self, BufRead, IsTerminal, Write as _};

use anyhow::{Context, bail};

/// The one line that standard input holds, the `wanted`, which it asks for on
/// standard error if somebody is to type it.
pub(crate) fn read_line(wanted: &str) -> anyhow::Result<String> {
    let input = io::stdin();
    let is_typed = input.is_terminal();
    if is_typed {
        eprint!("The {wanted}: ");
        io::stderr().flush().context("asking for it")?;
    }
    only_line(&mut input.lock(), !is_typed)
        .with_context(|| format!("reading the {wanted} from standard input"))
}

/// The one line that `input` holds, without its end. Where `to_the_end`, it
/// makes sure that nothing follows: a second address that was passed over
/// would look as if something had been done about it.
fn only_line(input: &mut impl BufRead, to_the_end: bool) -> anyhow::Result<String> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    let line = line.trim();
    if line.is_empty() {
        bail!("it is empty. In a container, it needs `-i`");
    }
    if to_the_end {
        let mut rest = String::new();
        input.read_to_string(&mut rest)?;
        if !rest.trim().is_empty() {
            bail!("it has more than one line");
        }
    }
    Ok(line.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_input_holds_one_line() {
        let line = |typed: &str| only_line(&mut typed.as_bytes(), true);
        assert_eq!(line("Ada Lovelace").unwrap(), "Ada Lovelace");
        assert_eq!(line(" ada@example.com \r\n\n").unwrap(), "ada@example.com");

        for (typed, why) in [
            ("", "it is empty"),
            ("\nada@example.com\n", "it is empty"),
            (
                "ada@example.com\nbob@example.com\n",
                "it has more than one line",
            ),
        ] {
            let refused = line(typed).expect_err("not one line").to_string();
            assert!(refused.starts_with(why), "{typed:?}: {refused}");
        }
        // Somebody who types ends it with a line, not with the end of input.
        let mut typed = "Ada\nmore".as_bytes();
        assert_eq!(only_line(&mut typed, false).unwrap(), "Ada");
    }
}
