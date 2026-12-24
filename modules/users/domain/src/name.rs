use crate::UserError;

/// A display name: trimmed, 1 to [`UserName::MAX_CHARS`] characters, with no
/// control character and no line break, U+2028 and U+2029 included.
///
/// None of Unicode's direction embeddings, overrides and isolates is kept in
/// one: they are taken out. They change how the text after them reads too, up
/// to the end of its paragraph, and an address is often shown after its
/// user's name: after U+202E RIGHT-TO-LEFT OVERRIDE,
/// `moc.elpmaxe@ecalevol.ada` reads as `ada.lovelace@example.com` (ADR 0127).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserName(String);

impl UserName {
    pub const MAX_CHARS: usize = 100;

    pub fn parse(raw: &str) -> Result<Self, UserError> {
        let kept = raw.replace(turns_text, "");
        let name = kept.trim();
        if (1..=Self::MAX_CHARS).contains(&name.chars().count())
            && !name.chars().any(is_control_or_line_break)
        {
            Ok(Self(name.to_owned()))
        } else {
            Err(UserError::InvalidName)
        }
    }

    /// A name as it was stored, by this release or an earlier one. Earlier
    /// releases accepted U+2028 and U+2029 inside a name: they are read as
    /// spaces. They also kept the characters that turn text around, and
    /// where a name holds nothing else, each is read as U+FFFD REPLACEMENT
    /// CHARACTER. So every name that those releases stored still loads, and
    /// none breaks its line or changes how the text after it reads.
    /// Otherwise as [`UserName::parse`].
    pub fn from_stored(stored: &str) -> Result<Self, UserError> {
        let name = stored.replace(['\u{2028}', '\u{2029}'], " ");
        if name.contains(|c: char| !turns_text(c) && !c.is_whitespace()) {
            Self::parse(&name)
        } else {
            Self::parse(&name.replace(turns_text, "\u{fffd}"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A control character, or one of the two line breaks that are not:
/// U+2028 LINE SEPARATOR and U+2029 PARAGRAPH SEPARATOR.
fn is_control_or_line_break(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// One of Unicode's direction embeddings, overrides and isolates, or what
/// ends one. Its marks, such as U+200F RIGHT-TO-LEFT MARK, are none of
/// them: they act on what is beside them alone, as a Hebrew letter does, and
/// names may hold both.
fn turns_text(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_the_name() {
        assert_eq!(UserName::parse("  Ada  ").unwrap().as_str(), "Ada");
    }

    #[test]
    fn rejects_empty_and_overlong_names() {
        assert_eq!(UserName::parse("   "), Err(UserError::InvalidName));
        let long = "x".repeat(UserName::MAX_CHARS + 1);
        assert_eq!(UserName::parse(&long), Err(UserError::InvalidName));
    }

    #[test]
    fn rejects_control_characters() {
        for raw in [
            "Ada\u{0}",
            "Ada\nYour account is suspended",
            "Ada\u{2028}Your account is suspended",
            "Ada\u{2029}Your account is suspended",
            "Ada\tLovelace",
            "Ada\u{1b}[31m",
        ] {
            assert_eq!(UserName::parse(raw), Err(UserError::InvalidName), "{raw:?}");
        }
        assert_eq!(
            UserName::parse("Adá Lovelace").unwrap().as_str(),
            "Adá Lovelace"
        );
    }

    #[test]
    fn takes_out_what_would_turn_the_text_after_the_name_around() {
        for c in [
            '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}',
        ] {
            for raw in [format!("Ada{c}"), format!("{c} Ada"), format!("A{c}d{c}a")] {
                assert_eq!(UserName::parse(&raw).unwrap().as_str(), "Ada", "{raw:?}");
                assert_eq!(UserName::from_stored(&raw).unwrap().as_str(), "Ada");
            }
            assert_eq!(
                UserName::parse(&c.to_string()),
                Err(UserError::InvalidName),
                "nothing is left of {c:?}"
            );
        }
        let longest = "x".repeat(UserName::MAX_CHARS);
        assert_eq!(
            UserName::parse(&format!("\u{2068}{longest}\u{2069}")),
            UserName::parse(&longest),
            "what is taken out does not count"
        );
    }

    #[test]
    fn accepts_names_of_any_script() {
        for name in [
            "עדה לאבלייס",
            "عائشة",
            "Ada\u{200f}",   // a mark, which acts on what is beside it alone
            "می\u{200c}ترا", // a joiner, which the spelling may need
            "এষা রায়",
        ] {
            assert_eq!(UserName::parse(name).unwrap().as_str(), name);
        }
    }

    #[test]
    fn a_stored_name_of_nothing_else_is_read_as_replacement_characters() {
        for (stored, read) in [
            ("\u{202e}", "\u{fffd}"),
            ("\u{2067} \u{2069}", "\u{fffd} \u{fffd}"),
            ("\u{202e}\u{2028}\u{202c}", "\u{fffd} \u{fffd}"),
        ] {
            assert_eq!(UserName::from_stored(stored).unwrap().as_str(), read);
        }
        assert_eq!(UserName::from_stored(" "), Err(UserError::InvalidName));
        assert_eq!(UserName::from_stored(""), Err(UserError::InvalidName));
    }

    #[test]
    fn a_stored_line_break_is_read_as_a_space() {
        for stored in ["Ada\u{2028}Lovelace", "Ada\u{2029}Lovelace"] {
            assert_eq!(
                UserName::from_stored(stored).unwrap().as_str(),
                "Ada Lovelace"
            );
        }
        assert_eq!(
            UserName::from_stored("Ada\nLovelace"),
            Err(UserError::InvalidName),
            "any other character a name may not hold is still refused"
        );
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// Mostly names, some past the longest, and mostly what names may
        /// not hold.
        fn name_text() -> impl Strategy<Value = String> {
            let special = prop::sample::select(
                &[
                    'a', ' ', '\r', '\n', '\t', '\u{0}', '\u{1b}', '\u{85}', '\u{a0}', '\u{3000}',
                    '\u{2028}', '\u{2029}', '\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}', 'é',
                ][..],
            );
            prop_oneof![
                string_regex(" {0,2}[a-zA-Z0-9 .'é報-]{0,105} {0,2}").unwrap(),
                prop::collection::vec(prop_oneof![3 => special, 1 => any::<char>()], 0..30)
                    .prop_map(String::from_iter),
            ]
        }

        /// Names as earlier releases may have stored them, with line breaks
        /// and characters that turn text around among theirs.
        fn stored_name_text() -> impl Strategy<Value = String> {
            string_regex(
                "[a-zA-Z0-9 .'é報\u{2028}\u{2029}\u{202a}-\u{202e}\u{2066}-\u{2069}-]{1,100}",
            )
            .unwrap()
        }

        proptest! {
            #[test]
            fn a_name_is_trimmed_without_what_it_may_not_hold_and_reads_back_the_same(
                raw in name_text(),
            ) {
                if let Ok(name) = UserName::parse(&raw) {
                    let text = name.as_str();
                    let kept = raw.replace(turns_text, "");
                    prop_assert_eq!(text, kept.trim());
                    prop_assert!((1..=UserName::MAX_CHARS).contains(&text.chars().count()));
                    prop_assert!(!text.chars().any(char::is_control));
                    prop_assert!(!text.contains(['\u{2028}', '\u{2029}']), "a line break: {text:?}");
                    prop_assert!(!text.contains(turns_text), "{text:?}");
                    prop_assert_eq!(UserName::parse(text), Ok(name.clone()));
                    prop_assert_eq!(UserName::from_stored(text), Ok(name.clone()));
                }
            }

            #[test]
            fn every_name_that_earlier_releases_stored_still_loads(
                raw in prop_oneof![name_text(), stored_name_text()],
            ) {
                // What they stored: the name trimmed, 1 to 100 characters,
                // with no control character.
                let stored = raw.trim();
                if (1..=UserName::MAX_CHARS).contains(&stored.chars().count())
                    && !stored.chars().any(char::is_control)
                {
                    let name = UserName::from_stored(stored);
                    prop_assert!(name.is_ok(), "{stored:?}");
                    prop_assert!(!name.unwrap().as_str().contains(turns_text), "{stored:?}");
                }
            }
        }
    }
}
