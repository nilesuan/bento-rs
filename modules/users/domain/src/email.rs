use std::{fmt, ops::RangeInclusive};

use crate::UserError;

/// Characters that an address in a header could use to carry a display
/// name, a comment, a second address or a route: refused, so that each
/// sender reads the address as the one mailbox it looks like.
const SPECIALS: [char; 11] = ['<', '>', '"', '(', ')', ',', ';', ':', '[', ']', '\\'];

/// Characters that do not show, or that only format the text around them:
/// refused, so that nobody signs up with an address that looks like someone
/// else's and differs from it only by one of them (ADR 0127). They are
/// Unicode's format characters (general category `Cf`), the others that it
/// tells programs to draw as nothing (`Default_Ignorable_Code_Point`, which
/// sets some code points aside for later ones), five that are drawn as a
/// blank, though they are not whitespace, and U+0307, a dot above: many
/// fonts draw an `i` or a `j` the same with it as without, and the letters
/// that are written with one, such as `ż`, are characters of their own.
const INVISIBLE: [RangeInclusive<char>; 30] = [
    '\u{ad}'..='\u{ad}',       // soft hyphen
    '\u{307}'..='\u{307}',     // a dot above, which an i and a j have already
    '\u{34f}'..='\u{34f}',     // combining grapheme joiner
    '\u{600}'..='\u{605}',     // Arabic number signs
    '\u{61c}'..='\u{61c}',     // Arabic letter mark
    '\u{6dd}'..='\u{6dd}',     // Arabic end of ayah
    '\u{70f}'..='\u{70f}',     // Syriac abbreviation mark
    '\u{890}'..='\u{891}',     // Arabic pound and piastre marks
    '\u{8e2}'..='\u{8e2}',     // Arabic disputed end of ayah
    '\u{115f}'..='\u{1160}',   // Hangul fillers
    '\u{17b4}'..='\u{17b5}',   // Khmer inherent vowels
    '\u{180b}'..='\u{180f}',   // Mongolian variation selectors and vowel separator
    '\u{200b}'..='\u{200f}',   // zero-width space and joiners, direction marks
    '\u{202a}'..='\u{202e}',   // direction embeddings and overrides
    '\u{2060}'..='\u{206f}',   // word joiner, invisible operators, direction isolates
    '\u{2800}'..='\u{2800}',   // a blank: the braille pattern with no dots
    '\u{3164}'..='\u{3164}',   // Hangul filler
    '\u{fe00}'..='\u{fe0f}',   // variation selectors
    '\u{feff}'..='\u{feff}',   // byte order mark
    '\u{ffa0}'..='\u{ffa0}',   // halfwidth Hangul filler
    '\u{fff0}'..='\u{fffb}',   // set aside, and interlinear annotations
    '\u{fffc}'..='\u{fffc}',   // a blank: what stands for an embedded object
    '\u{110bd}'..='\u{110bd}', // Kaithi number sign
    '\u{110cd}'..='\u{110cd}', // Kaithi number sign above
    '\u{13430}'..='\u{1343f}', // Egyptian hieroglyphs' joiners and enclosures
    '\u{13441}'..='\u{13442}', // blanks: Egyptian hieroglyphs' full and half ones
    '\u{1bca0}'..='\u{1bca3}', // shorthand format controls
    '\u{1d159}'..='\u{1d159}', // a blank: the musical null notehead
    '\u{1d173}'..='\u{1d17a}', // musical format controls
    '\u{e0000}'..='\u{e0fff}', // tags, more variation selectors, and set aside
];

/// A syntactically valid, lower-cased email address: `local@domain.tld`,
/// with no whitespace, control character, [`SPECIALS`] or [`INVISIBLE`]
/// character. It may hold letters of any script, so two addresses can still
/// look the same: one may have a letter that looks like the other's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Email(String);

impl Email {
    pub const MAX_LEN: usize = 254;

    /// Trims and lower-cases `raw`, then checks that it looks like
    /// `local@domain.tld`. Deliverability is not checked.
    ///
    /// U+FFFD REPLACEMENT CHARACTER is refused too: a stored address that
    /// holds an [`INVISIBLE`] character is shown with it
    /// ([`Email::from_stored`]), and nobody signs up with what it shows.
    pub fn parse(raw: &str) -> Result<Self, UserError> {
        let email = well_formed(raw)?;
        let refused = |c: char| is_invisible(c) || c == char::REPLACEMENT_CHARACTER;
        if email.chars().any(refused) {
            Err(UserError::InvalidEmail)
        } else {
            Ok(Self(email))
        }
    }

    /// An address as it was stored, by this release or an earlier one.
    /// Earlier releases accepted [`INVISIBLE`] characters: each is read as
    /// U+FFFD REPLACEMENT CHARACTER, so that every address those releases
    /// stored still loads, and shows that it is not the one it looks like.
    /// It may then be longer than [`Email::MAX_LEN`]. No address that
    /// [`Email::parse`] accepts finds its user, and it is no mailbox of
    /// theirs: nothing that is sent to it reaches them. Otherwise as `parse`.
    pub fn from_stored(stored: &str) -> Result<Self, UserError> {
        let email = well_formed(stored)?;
        Ok(Self(email.replace(is_invisible, "\u{fffd}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `raw`, trimmed and lower-cased, if it is an address by the rules that
/// every release has had: all but the one on characters that do not show.
fn well_formed(raw: &str) -> Result<String, UserError> {
    let email = raw.trim().to_lowercase();
    let looks_valid = email.len() <= Email::MAX_LEN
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
        Ok(email)
    } else {
        Err(UserError::InvalidEmail)
    }
}

fn is_invisible(c: char) -> bool {
    INVISIBLE.iter().any(|range| range.contains(&c))
}

impl fmt::Display for Email {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, Hir};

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

    #[test]
    fn rejects_an_address_that_only_looks_like_someone_elses() {
        for raw in [
            "ada\u{200b}@example.com",         // a zero-width space
            "a\u{200d}da@example.com",         // a zero-width joiner
            "\u{202e}ada\u{202c}@example.com", // from right to left, until its end
            "ada\u{3164}@example.com",         // the Hangul filler
            "ada\u{e0061}@example.com",        // a tag
            "ada@exam\u{ad}ple.com",           // a soft hyphen
            "ada@example\u{2060}.com",         // a word joiner
            "ada@example.com\u{feff}",         // a byte order mark
            "ada@example.com\u{2800}",         // a braille pattern with no dots
            "admi\u{307}n@example.com",        // a dot above an i, which has one
            "ADM\u{130}N@example.com",         // its capital, as Turkish has it
            "ada\u{fffd}@example.com",         // what a stored one of these shows
        ] {
            assert_eq!(Email::parse(raw), Err(UserError::InvalidEmail), "{raw:?}");
        }
    }

    #[test]
    fn accepts_letters_of_any_script() {
        for address in [
            "élodie@exämple.fr",
            "e\u{301}lodie@example.fr", // its accent, as a mark of its own
            "用户@例子.广告",
            "\u{430}da@example.com", // a Cyrillic letter, which looks like an a
            "żaneta@example.pl",
        ] {
            assert_eq!(Email::parse(address).unwrap().as_str(), address);
        }
    }

    /// A version of Unicode with new ones fails here, once `regex-syntax`
    /// has its tables: add them to [`INVISIBLE`].
    #[test]
    fn the_invisible_characters_are_unicodes_and_six_more() {
        let listed = INVISIBLE.map(|range| ClassUnicodeRange::new(*range.start(), *range.end()));

        assert_eq!(
            Hir::class(Class::Unicode(ClassUnicode::new(listed))),
            regex_syntax::parse(concat!(
                r"[\p{Cf}\p{Default_Ignorable_Code_Point}",
                r"\x{2800}\x{fffc}\x{13441}\x{13442}\x{1d159}\x{307}]",
            ))
            .unwrap(),
            "left: INVISIBLE, right: what it should list"
        );
    }

    #[test]
    fn an_invisible_character_that_was_stored_is_shown() {
        for (stored, read) in [
            ("ada\u{200b}@example.com", "ada\u{fffd}@example.com"),
            ("\u{200b}@example.com", "\u{fffd}@example.com"),
            ("admi\u{307}n@example.com", "admi\u{fffd}n@example.com"),
            ("ada\u{fffd}@example.com", "ada\u{fffd}@example.com"),
            (
                "\u{202e}ada@exam\u{ad}ple.com\u{2800}",
                "\u{fffd}ada@exam\u{fffd}ple.com\u{fffd}",
            ),
        ] {
            assert_eq!(Email::from_stored(stored).unwrap().as_str(), read);
        }
        assert_eq!(
            Email::from_stored("ada @example.com"),
            Err(UserError::InvalidEmail),
            "any other character an address may not hold is still refused"
        );
    }

    #[test]
    fn a_stored_address_may_be_the_longest_before_its_invisible_characters_show() {
        // Two bytes each, and three once they are read as U+FFFD.
        let local = "\u{ad}".repeat((Email::MAX_LEN - "@example.com".len()) / 2);
        let stored = format!("{local}@example.com");
        assert_eq!(stored.len(), Email::MAX_LEN);

        let email = Email::from_stored(&stored).unwrap();

        assert_eq!(email.as_str(), stored.replace('\u{ad}', "\u{fffd}"));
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

        /// Addresses as earlier releases may have stored them, with
        /// invisible characters among theirs, some as long as they may be.
        fn stored_email_text() -> impl Strategy<Value = String> {
            prop_oneof![
                string_regex(
                    "[aié\u{ad}\u{200b}\u{307}\u{fffd}]{1,9}@[a\u{ad}\u{2060}]{1,9}\\.[a\u{feff}]{1,9}"
                )
                .unwrap(),
                string_regex("[a\u{ad}]{60,90}@[a\u{ad}]{40,60}\\.[a\u{ad}]{40,60}").unwrap(),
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
            fn an_email_is_lowercased_and_the_same_in_any_case(
                raw in prop_oneof![email_text(), stored_email_text()],
            ) {
                if let Ok(email) = Email::parse(&raw) {
                    let text = email.as_str();
                    prop_assert_eq!(text, text.to_lowercase());
                    prop_assert!(text.len() <= Email::MAX_LEN);
                    prop_assert!(is_local_at_domain_tld(text));
                    let forbidden =
                        |c: char| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c);
                    prop_assert!(!text.chars().any(forbidden));
                    prop_assert!(!text.chars().any(is_invisible), "{text:?}");
                    prop_assert!(!text.contains(char::REPLACEMENT_CHARACTER), "{text:?}");
                    prop_assert_eq!(Email::parse(&text.to_ascii_uppercase()), Ok(email.clone()));
                    prop_assert_eq!(Email::parse(text), Ok(email.clone()));
                    prop_assert_eq!(Email::from_stored(text), Ok(email.clone()));
                }
            }

            #[test]
            fn every_address_that_earlier_releases_stored_still_loads(
                raw in prop_oneof![email_text(), stored_email_text()],
            ) {
                // What they stored: `local@domain.tld`, trimmed and
                // lower-cased, at most 254 bytes, with no whitespace,
                // control character or special.
                let stored = raw.trim().to_lowercase();
                if stored.len() <= 254
                    && is_local_at_domain_tld(&stored)
                    && !stored
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c))
                {
                    let email = Email::from_stored(&stored);
                    prop_assert!(
                        email.is_ok_and(|email| !email.as_str().chars().any(is_invisible)),
                        "{stored:?}"
                    );
                }
            }
        }
    }
}
