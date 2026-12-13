use std::fmt;

use crate::UserError;

/// Characters that an address in a header could use to carry a display
/// name, a comment, a second address or a route: refused, so that each
/// sender reads the address as the one mailbox it looks like.
const SPECIALS: [char; 11] = ['<', '>', '"', '(', ')', ',', ';', ':', '[', ']', '\\'];

/// A syntactically valid, lower-cased email address: `local@domain.tld`,
/// with no whitespace, control character or [`SPECIALS`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Email(String);

impl Email {
    pub const MAX_LEN: usize = 254;

    /// Trims and lower-cases `raw`, then checks that it looks like
    /// `local@domain.tld`. Deliverability is not checked.
    pub fn parse(raw: &str) -> Result<Self, UserError> {
        let email = raw.trim().to_lowercase();
        let looks_valid = email.len() <= Self::MAX_LEN
            && !email
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c))
            && email.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.contains('@')
                    && domain.split('.').count() >= 2
                    && domain.split('.').all(|label| !label.is_empty())
            });
        if looks_valid {
            Ok(Self(email))
        } else {
            Err(UserError::InvalidEmail)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_case_and_surrounding_whitespace() {
        let email = Email::parse("  Ada@Example.COM ").unwrap();
        assert_eq!(email.as_str(), "ada@example.com");
    }

    #[test]
    fn rejects_malformed_addresses() {
        for raw in [
            "",
            "ada",
            "@example.com",
            "ada@",
            "ada@example",
            "ada@@example.com",
            "ada@example..com",
            "a da@example.com",
            "a\u{0}@example.com",
            "ada\u{7}@example.com",
            "Eve <eve@example.com>",
            "\"ada\"@example.com",
            "ada(comment)@example.com",
            "ada@example.com,eve@example.com",
            "ada;eve@example.com",
            "ada@[127.0.0.1]",
            "@relay.example:ada@example.com",
            "ada\\@example.com",
        ] {
            assert_eq!(Email::parse(raw), Err(UserError::InvalidEmail), "{raw:?}");
        }
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// Mostly addresses, in any case and with letters whose lower case
        /// is longer or not ASCII, some past the longest, and mostly what
        /// addresses may not hold.
        fn email_text() -> impl Strategy<Value = String> {
            let special = prop::sample::select(
                &[
                    'a', 'A', '@', '.', ' ', '\t', '\n', '\u{0}', '\u{a0}', '<', '>', '"', '(',
                    ')', ',', ';', ':', '[', ']', '\\', 'É', 'Σ', 'İ', 'Ⱥ', '\u{212a}',
                ][..],
            );
            prop_oneof![
                string_regex(concat!(
                    " ?[a-zA-Z0-9.+_ÉΣİȺß\u{212a}-]{1,20}",
                    "@[a-zA-Z0-9Σ\u{212a}-]{0,10}(\\.[a-zA-Z0-9-]{0,10}){0,3} ?",
                ))
                .unwrap(),
                string_regex("[a-zA-Z]{60,64}@[a-z]{60,64}\\.[a-z]{60,64}\\.[a-zȺ]{60,64}")
                    .unwrap(),
                prop::collection::vec(prop_oneof![3 => special, 1 => any::<char>()], 0..30)
                    .prop_map(String::from_iter),
            ]
        }

        /// `local@domain.tld`: one `@`, something before it, and a domain of
        /// two labels or more, none of them empty.
        fn is_local_at_domain_tld(address: &str) -> bool {
            address.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.contains('@')
                    && domain.contains('.')
                    && domain.split('.').all(|label| !label.is_empty())
            })
        }

        proptest! {
            #[test]
            fn an_email_is_lowercased_and_the_same_in_any_case(raw in email_text()) {
                if let Ok(email) = Email::parse(&raw) {
                    let text = email.as_str();
                    prop_assert_eq!(text, text.to_lowercase());
                    prop_assert!(text.len() <= Email::MAX_LEN);
                    prop_assert!(is_local_at_domain_tld(text));
                    let forbidden =
                        |c: char| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c);
                    prop_assert!(!text.chars().any(forbidden));
                    prop_assert_eq!(Email::parse(&text.to_ascii_uppercase()), Ok(email.clone()));
                    prop_assert_eq!(Email::parse(text), Ok(email.clone()));
                }
            }
        }
    }
}
