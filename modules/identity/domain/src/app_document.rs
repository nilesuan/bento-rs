//! What an app says of itself, in the document at its address (OAuth
//! Client ID Metadata Document, draft-ietf-oauth-client-id-metadata-document).

use std::{fmt, ops::RangeInclusive};

use crate::{AppAddress, IdentityError};

/// What an app says of itself, once it is known to be the app's own: the
/// document at its [`AppAddress`] names that address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDocument {
    name: Option<AppName>,
    return_addresses: Vec<String>,
}

/// A document as it was read: the fields that matter here, unchecked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppDocumentFields {
    /// `client_id`.
    pub client_id: String,
    /// `client_name`.
    pub client_name: Option<String>,
    /// `redirect_uris`.
    pub redirect_uris: Vec<String>,
    /// `token_endpoint_auth_methods_supported`, or, in a document without
    /// it, `token_endpoint_auth_method` alone.
    pub auth_methods: Option<Vec<String>>,
    /// Whether it has a `client_secret`, which anyone could read there.
    pub publishes_a_secret: bool,
}

impl AppDocument {
    /// Checks `fields`, read at `address`. It must say that it is the
    /// document of that very address, or a copy put elsewhere on the host
    /// would do for another app's; and the app must be one that proves by
    /// its code and its PKCE verifier alone that it is the one that asked,
    /// since this server takes no other proof (`none`). A document that
    /// says nothing of it means that.
    pub fn new(address: &AppAddress, fields: AppDocumentFields) -> Result<Self, IdentityError> {
        if fields.client_id != address.as_str() {
            return Err(IdentityError::UnreadableApp(
                "it is another app's: its `client_id` is not the address that it is at",
            ));
        }
        if fields.publishes_a_secret {
            return Err(IdentityError::UnreadableApp(
                "it holds a `client_secret`, which is no secret there",
            ));
        }
        let methods = fields.auth_methods.as_deref();
        if !methods.is_none_or(|methods| methods.iter().any(|method| method == "none")) {
            return Err(IdentityError::UnreadableApp(
                "the app wants to prove who it is in a way that this server does not take: \
                 its `token_endpoint_auth_methods_supported` lacks `none`",
            ));
        }
        Ok(Self {
            name: fields.client_name.as_deref().and_then(AppName::parse),
            return_addresses: fields.redirect_uris,
        })
    }

    /// What the app calls itself, if it is a name that people can read.
    /// Nothing proves it: any app can call itself anything.
    pub fn name(&self) -> Option<&AppName> {
        self.name.as_ref()
    }

    /// Where it says that people may be sent back to.
    pub fn return_addresses(&self) -> &[String] {
        &self.return_addresses
    }
}

/// What an app calls itself: up to 60 characters, all of which people see
/// as they are, in the order that they are in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppName(String);

impl AppName {
    /// The longest, in characters.
    pub const MAX_CHARS: usize = 60;

    /// The name, trimmed. `None` for one that is empty, too long, or holds
    /// a control character or one that is [`HIDDEN`]: whoever reads it
    /// would not know what it says.
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim();
        let readable = (1..=Self::MAX_CHARS).contains(&name.chars().count())
            && !name.chars().any(|c| c.is_control() || is_hidden(c));
        readable.then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AppName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Characters that people do not see as they are: Unicode's format
/// characters (general category `Cf`), which show as nothing, join others or
/// turn the text around them; the others that it tells programs to draw as
/// nothing (`Default_Ignorable_Code_Point`); its line and paragraph
/// separators (`Zl`, `Zp`); those for private use (`Co`), for which a font
/// may hold anything, such as another company's logo; what stands for
/// something unreadable; and six more that fonts draw as a blank or as
/// nothing.
const HIDDEN: [RangeInclusive<char>; 32] = [
    '\u{ad}'..='\u{ad}',         // soft hyphen
    '\u{34f}'..='\u{34f}',       // combining grapheme joiner
    '\u{600}'..='\u{605}',       // Arabic number signs
    '\u{61c}'..='\u{61c}',       // Arabic letter mark
    '\u{6dd}'..='\u{6dd}',       // Arabic end of ayah
    '\u{70f}'..='\u{70f}',       // Syriac abbreviation mark
    '\u{890}'..='\u{891}',       // Arabic pound and piastre marks
    '\u{8e2}'..='\u{8e2}',       // Arabic disputed end of ayah
    '\u{115f}'..='\u{1160}',     // Hangul fillers
    '\u{17b4}'..='\u{17b5}',     // Khmer inherent vowels
    '\u{180b}'..='\u{180f}',     // Mongolian variation selectors and vowel separator
    '\u{200b}'..='\u{200f}',     // zero-width space and joiners, direction marks
    '\u{2028}'..='\u{202e}',     // separators, direction embeddings and overrides
    '\u{2060}'..='\u{206f}',     // word joiner, invisible operators, direction isolates
    '\u{2800}'..='\u{2800}',     // a blank: the braille pattern with no dots
    '\u{3164}'..='\u{3164}',     // Hangul filler
    '\u{e000}'..='\u{f8ff}',     // private use
    '\u{fe00}'..='\u{fe0f}',     // variation selectors
    '\u{feff}'..='\u{feff}',     // byte order mark
    '\u{ffa0}'..='\u{ffa0}',     // halfwidth Hangul filler
    '\u{fff0}'..='\u{fffd}',     // set aside, annotations, and what stands for others
    '\u{110bd}'..='\u{110bd}',   // Kaithi number sign
    '\u{110cd}'..='\u{110cd}',   // Kaithi number sign above
    '\u{13430}'..='\u{1343f}',   // Egyptian hieroglyphs' joiners and enclosures
    '\u{13441}'..='\u{13442}',   // blanks: Egyptian hieroglyphs' full and half ones
    '\u{16fe4}'..='\u{16fe4}',   // nothing: the filler of the Khitan small script
    '\u{1bca0}'..='\u{1bca3}',   // shorthand format controls
    '\u{1d159}'..='\u{1d159}',   // a blank: the musical null notehead
    '\u{1d173}'..='\u{1d17a}',   // musical format controls
    '\u{e0000}'..='\u{e0fff}',   // tags, more variation selectors, and set aside
    '\u{f0000}'..='\u{ffffd}',   // private use
    '\u{100000}'..='\u{10fffd}', // private use
];

fn is_hidden(c: char) -> bool {
    HIDDEN.iter().any(|range| range.contains(&c))
}

#[cfg(test)]
mod tests {
    use regex_syntax::hir::{Class, ClassUnicode, ClassUnicodeRange, Hir};

    use super::*;

    const ADDRESS: &str = "https://claude.ai/oauth/claude-code-client-metadata";

    fn fields() -> AppDocumentFields {
        AppDocumentFields {
            client_id: ADDRESS.to_owned(),
            client_name: Some("Claude Code".to_owned()),
            redirect_uris: vec!["http://localhost/callback".to_owned()],
            auth_methods: Some(vec!["none".to_owned()]),
            publishes_a_secret: false,
        }
    }

    fn read(fields: AppDocumentFields) -> Result<AppDocument, IdentityError> {
        AppDocument::new(&AppAddress::parse(ADDRESS).unwrap(), fields)
    }

    #[test]
    fn a_document_says_the_apps_name_and_where_people_go_back_to() {
        let document = read(fields()).unwrap();

        assert_eq!(document.name().unwrap().as_str(), "Claude Code");
        assert_eq!(document.return_addresses(), ["http://localhost/callback"]);
    }

    #[test]
    fn a_document_of_another_address_is_refused() {
        for client_id in [
            "",
            "https://claude.ai/oauth/claude-code-client-metadata/",
            "https://claude.ai:443/oauth/claude-code-client-metadata",
            "https://CLAUDE.ai/oauth/claude-code-client-metadata",
            "https://evil.example/client.json",
        ] {
            let refused = read(AppDocumentFields {
                client_id: client_id.to_owned(),
                ..fields()
            });
            assert!(
                matches!(refused, Err(IdentityError::UnreadableApp(_))),
                "{client_id}"
            );
        }
    }

    #[test]
    fn an_app_must_be_one_that_needs_no_secret() {
        let with = |methods: Option<&[&str]>, publishes_a_secret| {
            read(AppDocumentFields {
                auth_methods: methods
                    .map(|methods| methods.iter().map(|method| (*method).to_owned()).collect()),
                publishes_a_secret,
                ..fields()
            })
        };

        assert!(with(None, false).is_ok(), "it says nothing: `none`");
        assert!(with(Some(&["private_key_jwt", "none"]), false).is_ok());
        for refused in [
            with(Some(&[]), false),
            with(Some(&["private_key_jwt"]), false),
            with(Some(&["client_secret_basic"]), false),
            with(Some(&["none"]), true),
            with(None, true),
        ] {
            assert!(matches!(refused, Err(IdentityError::UnreadableApp(_))));
        }
    }

    /// A version of Unicode with new ones fails here, once `regex-syntax`
    /// has its tables: add them to [`HIDDEN`].
    #[test]
    fn the_characters_that_a_name_may_not_hold_are_unicodes_and_eight_more() {
        let listed = HIDDEN.map(|range| ClassUnicodeRange::new(*range.start(), *range.end()));

        assert_eq!(
            Hir::class(Class::Unicode(ClassUnicode::new(listed))),
            regex_syntax::parse(concat!(
                r"[\p{Cf}\p{Default_Ignorable_Code_Point}\p{Zl}\p{Zp}\p{Co}",
                r"\x{2800}\x{fffc}\x{fffd}\x{13441}\x{13442}\x{16fe4}\x{1d159}]",
            ))
            .unwrap(),
            "left: HIDDEN, right: what it should list"
        );
    }

    #[test]
    fn a_name_that_people_could_not_read_as_it_is_is_left_out() {
        for (name, read) in [
            ("Claude Code", "Claude Code"),
            ("  Claude  ", "Claude"),
            ("Assistente d'arte", "Assistente d'arte"),
            ("\u{52a9}\u{624b}", "\u{52a9}\u{624b}"),
            ("\u{0645}\u{0633}", "\u{0645}\u{0633}"),
            ("Caf\u{e9} \u{2615}", "Caf\u{e9} \u{2615}"),
            (&"a".repeat(60), &"a".repeat(60)),
        ] {
            assert_eq!(AppName::parse(name).unwrap().as_str(), read, "{name}");
        }
        for name in [
            "",
            "   ",
            &"a".repeat(61),
            "Claude\nYou are signed in",
            "Claude\u{0}",
            "Claude\u{202e}edoC",
            "Claude\u{200b}",
            "Clau\u{ad}de",
            "\u{2800}",
            "\u{3164}",
            "Claude\u{2028}Code",
            "Claude\u{e0041}",
            "Claude\u{f8ff}",
            "\u{fffd}",
        ] {
            assert_eq!(AppName::parse(name), None, "{name:?}");
        }
        let unnamed = read(AppDocumentFields {
            client_name: Some("\u{202e}".to_owned()),
            ..fields()
        });
        assert_eq!(unnamed.unwrap().name(), None, "the app can still ask");
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// Mostly names that people can read, some past the longest, and
        /// mostly what names may not hold.
        fn name_text() -> impl Strategy<Value = String> {
            let special = prop::sample::select(
                &[
                    'a', ' ', '\t', '\n', '\u{0}', '\u{85}', '\u{a0}', '\u{ad}', '\u{200d}',
                    '\u{202e}', '\u{2028}', '\u{2069}', '\u{2800}', '\u{3000}', '\u{fe0f}',
                    '\u{fffd}', '\u{52a9}',
                ][..],
            );
            prop_oneof![
                string_regex("[ .a-zA-Z0-9\u{e9}\u{52a9}'-]{0,64}").unwrap(),
                prop::collection::vec(prop_oneof![3 => special, 1 => any::<char>()], 0..24)
                    .prop_map(String::from_iter),
            ]
        }

        proptest! {
            #[test]
            fn a_name_is_what_the_app_sent_trimmed_and_people_see_all_of_it(raw in name_text()) {
                let sent = raw.trim();
                let readable = (1..=AppName::MAX_CHARS).contains(&sent.chars().count())
                    && !sent.contains(|c: char| c.is_control() || is_hidden(c));

                let name = AppName::parse(&raw);

                prop_assert_eq!(name.is_some(), readable, "{:?}", raw);
                if let Some(name) = name {
                    prop_assert_eq!(name.as_str(), sent);
                    prop_assert_eq!(name.to_string(), sent);
                    prop_assert_eq!(AppName::parse(sent), Some(name), "read again as itself");
                }
            }
        }
    }
}
