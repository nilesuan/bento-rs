use crate::UserError;

/// A display name: trimmed, 1 to [`UserName::MAX_CHARS`] characters, with no
/// control character and no line break, U+2028 and U+2029 included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserName(String);

impl UserName {
    pub const MAX_CHARS: usize = 100;

    pub fn parse(raw: &str) -> Result<Self, UserError> {
        // Trimming would otherwise hide line and paragraph separators at the ends.
        if raw.contains(['\u{2028}', '\u{2029}']) {
            return Err(UserError::InvalidName);
        }
        let name = raw.trim();
        if (1..=Self::MAX_CHARS).contains(&name.chars().count())
            && !name.chars().any(char::is_control)
        {
            Ok(Self(name.to_owned()))
        } else {
            Err(UserError::InvalidName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_the_name() {
        assert_eq!(UserName::parse(" \tAda\u{a0} ").unwrap().as_str(), "Ada");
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
    fn rejects_line_and_paragraph_separators_even_at_the_ends() {
        for separator in ['\u{2028}', '\u{2029}'] {
            for raw in [
                format!("{separator}Ada"),
                format!("Ada{separator}"),
                format!("Ada{separator}Lovelace"),
            ] {
                assert_eq!(
                    UserName::parse(&raw),
                    Err(UserError::InvalidName),
                    "{raw:?}"
                );
            }
        }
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
                }
            }
        }
    }
}
