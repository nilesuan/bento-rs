use crate::UserError;

/// A display name: trimmed, 1 to [`UserName::MAX_CHARS`] characters, with no
/// control character and no line break, U+2028 and U+2029 included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserName(String);

impl UserName {
    pub const MAX_CHARS: usize = 100;

    pub fn parse(raw: &str) -> Result<Self, UserError> {
        let name = raw.trim();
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
    /// spaces, so that every name those releases stored still loads, and
    /// none holds a line break. Otherwise as [`UserName::parse`].
    pub fn from_stored(stored: &str) -> Result<Self, UserError> {
        Self::parse(&stored.replace(['\u{2028}', '\u{2029}'], " "))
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
                    '\u{2028}', '\u{2029}', 'é',
                ][..],
            );
            prop_oneof![
                string_regex(" {0,2}[a-zA-Z0-9 .'é報-]{0,105} {0,2}").unwrap(),
                prop::collection::vec(prop_oneof![3 => special, 1 => any::<char>()], 0..30)
                    .prop_map(String::from_iter),
            ]
        }

        /// Names as earlier releases may have stored them, with U+2028 and
        /// U+2029 among their characters.
        fn stored_name_text() -> impl Strategy<Value = String> {
            string_regex("[a-zA-Z0-9 .'é報\u{2028}\u{2029}-]{1,100}").unwrap()
        }

        proptest! {
            #[test]
            fn a_name_is_trimmed_without_control_characters_and_reads_back_the_same(
                raw in name_text(),
            ) {
                if let Ok(name) = UserName::parse(&raw) {
                    let text = name.as_str();
                    prop_assert_eq!(text, raw.trim());
                    prop_assert!((1..=UserName::MAX_CHARS).contains(&text.chars().count()));
                    prop_assert!(!text.chars().any(char::is_control));
                    prop_assert!(!text.contains(['\u{2028}', '\u{2029}']), "a line break: {text:?}");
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
                }
            }
        }
    }
}
