use std::fmt;

use crate::NotificationError;

/// Characters that an address in a header could use to carry a display
/// name, a comment, a second address or a route: refused, so that each
/// sender reads the address as the one mailbox it looks like.
const SPECIALS: [char; 11] = ['<', '>', '"', '(', ')', ',', ';', ':', '[', ']', '\\'];

/// An address that looks deliverable: `local@domain.tld`, without
/// whitespace, control characters or [`SPECIALS`], at most 254 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailAddress(String);

impl EmailAddress {
    pub const MAX_LEN: usize = 254;

    pub fn parse(raw: &str) -> Result<Self, NotificationError> {
        let address = raw.trim();
        let looks_valid = address.len() <= Self::MAX_LEN
            && !address
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c))
            && address.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty()
                    && !domain.contains('@')
                    && domain.split('.').count() >= 2
                    && domain.split('.').all(|label| !label.is_empty())
            });
        if looks_valid {
            Ok(Self(address.to_owned()))
        } else {
            Err(NotificationError::InvalidRecipient)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for EmailAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A subject line: trimmed, 1 to [`Subject::MAX_CHARS`] characters, and a
/// single line, with no control character and no line break, U+2028 and
/// U+2029 included, so it cannot smuggle extra mail headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject(String);

impl Subject {
    pub const MAX_CHARS: usize = 200;

    pub fn parse(raw: &str) -> Result<Self, NotificationError> {
        let subject = raw.trim();
        let valid = (1..=Self::MAX_CHARS).contains(&subject.chars().count())
            && !subject
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'));
        if valid {
            Ok(Self(subject.to_owned()))
        } else {
            Err(NotificationError::InvalidSubject)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A plain-text email.
#[derive(Clone, PartialEq, Eq)]
pub struct Email {
    to: EmailAddress,
    subject: Subject,
    body: String,
}

/// Written by hand so that the body never reaches the logs: it may hold a
/// link that verifies an address or resets a password. Notifications, and
/// everything else that holds an email, print it this way.
impl fmt::Debug for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Email")
            .field("to", &self.to)
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .finish()
    }
}

impl Email {
    pub fn new(to: EmailAddress, subject: Subject, body: impl Into<String>) -> Self {
        Self {
            to,
            subject,
            body: body.into(),
        }
    }

    pub fn to(&self) -> &EmailAddress {
        &self.to
    }

    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    pub fn body(&self) -> &str {
        &self.body
    }

    /// Drops the body, which may hold a working link, once nothing will
    /// send it again.
    pub(crate) fn forget_body(&mut self) {
        self.body = String::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_leaves_out_the_body() {
        let email = Email::new(
            EmailAddress::parse("ada@example.com").unwrap(),
            Subject::parse("Reset your password").unwrap(),
            "https://app.example/reset-password?token=s3cr3t",
        );

        let debug = format!("{email:?}");

        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(debug.contains("ada@example.com"), "{debug}");
        assert!(debug.contains("Reset your password"), "{debug}");
    }

    #[test]
    fn accepts_plausible_addresses_and_rejects_the_rest() {
        assert_eq!(
            EmailAddress::parse(" ada@example.com ").unwrap().as_str(),
            "ada@example.com"
        );
        for raw in [
            "",
            "ada",
            "ada@",
            "@example.com",
            "ada@example",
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
            assert_eq!(
                EmailAddress::parse(raw),
                Err(NotificationError::InvalidRecipient),
                "{raw:?}"
            );
        }
    }

    #[test]
    fn a_subject_is_one_non_empty_line() {
        assert_eq!(Subject::parse(" Welcome ").unwrap().as_str(), "Welcome");
        for raw in [
            "",
            "   ",
            "Hi\r\nBcc: someone@example.com",
            "Hi\u{2028}Bcc: someone@example.com",
            "Hi\u{2029}Bcc: someone@example.com",
            "Hi\u{0}",
        ] {
            assert_eq!(
                Subject::parse(raw),
                Err(NotificationError::InvalidSubject),
                "{raw:?}"
            );
        }
        let long = "x".repeat(Subject::MAX_CHARS + 1);
        assert_eq!(
            Subject::parse(&long),
            Err(NotificationError::InvalidSubject)
        );
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// Text made mostly of `special` characters, with any others among
        /// them.
        fn text_of(special: &'static [char], max: usize) -> impl Strategy<Value = String> {
            prop::collection::vec(
                prop_oneof![3 => prop::sample::select(special), 1 => any::<char>()],
                0..=max,
            )
            .prop_map(String::from_iter)
        }

        /// Mostly addresses, some past the longest, and mostly what
        /// addresses may not hold.
        fn address_text() -> impl Strategy<Value = String> {
            prop_oneof![
                string_regex(
                    " ?[a-zA-Z0-9.+_é-]{1,20}@[a-zA-Z0-9-]{0,10}(\\.[a-zA-Z0-9-]{0,10}){0,3} ?"
                )
                .unwrap(),
                string_regex("[a-z]{60,64}@[a-z]{60,64}\\.[a-z]{60,64}\\.[a-z]{60,64}").unwrap(),
                text_of(
                    &[
                        'a', '@', '.', ' ', '\t', '\n', '\u{0}', '\u{a0}', '<', '>', '"', '(', ')',
                        ',', ';', ':', '[', ']', '\\', 'é',
                    ],
                    30,
                ),
            ]
        }

        /// Mostly subjects, some past the longest, and mostly what subjects
        /// may not hold.
        fn subject_text() -> impl Strategy<Value = String> {
            prop_oneof![
                string_regex(" {0,2}[a-zA-Z0-9 ,.!?é報-]{0,210} {0,2}").unwrap(),
                text_of(
                    &[
                        'a', ' ', '\r', '\n', '\t', '\u{0}', '\u{85}', '\u{a0}', '\u{3000}',
                        '\u{2028}', '\u{2029}', 'é'
                    ],
                    30,
                ),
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
            fn an_address_looks_deliverable_and_reads_back_the_same(raw in address_text()) {
                if let Ok(address) = EmailAddress::parse(&raw) {
                    let text = address.as_str();
                    prop_assert!(text.len() <= EmailAddress::MAX_LEN);
                    prop_assert!(is_local_at_domain_tld(text));
                    let forbidden =
                        |c: char| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c);
                    prop_assert!(!text.chars().any(forbidden));
                    prop_assert_eq!(EmailAddress::parse(text), Ok(address.clone()));
                }
            }

            #[test]
            fn a_subject_is_one_trimmed_line_and_reads_back_the_same(raw in subject_text()) {
                if let Ok(subject) = Subject::parse(&raw) {
                    let text = subject.as_str();
                    prop_assert_eq!(text, raw.trim());
                    prop_assert!((1..=Subject::MAX_CHARS).contains(&text.chars().count()));
                    prop_assert!(
                        !text.contains(['\r', '\n', '\u{2028}', '\u{2029}']),
                        "a line break: {text:?}"
                    );
                    prop_assert_eq!(Subject::parse(text), Ok(subject.clone()));
                }
            }
        }
    }
}
