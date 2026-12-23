//! A user's email address, as a client sends it when it signs up or
//! changes it, and as the database holds it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use users_domain::Email;

/// What `Email` refuses, so that a header holds one mailbox.
const SPECIALS: [char; 11] = ['<', '>', '"', '(', ')', ',', ';', ':', '[', ']', '\\'];

/// Some of the invisible characters that it refuses, so that an address
/// does not pass for someone else's (ADR 0127). A test of the crate checks
/// that it refuses them all.
const INVISIBLE: [char; 12] = [
    '\u{ad}',
    '\u{61c}',
    '\u{200b}',
    '\u{200d}',
    '\u{202e}',
    '\u{2060}',
    '\u{2800}',
    '\u{3164}',
    '\u{e202}',
    '\u{fe0f}',
    '\u{feff}',
    '\u{16fe4}',
];

/// Whether `address` holds one of them, or a dot above, U+0307, on anything
/// but the letters that Unicode has a character with it for.
fn hides_a_character(address: &str) -> bool {
    let chars: Vec<char> = address.chars().collect();
    let dotted = |at: usize| at > 0 && "abcdefghmnoprstwxyz".contains(chars[at - 1]);
    (0..chars.len())
        .any(|at| INVISIBLE.contains(&chars[at]) || (chars[at] == '\u{307}' && !dotted(at)))
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // An earlier release may have stored one with invisible characters: it
    // is kept as it was, to find its user by, and people see each of them.
    if let Ok(stored) = Email::from_stored(text) {
        assert_eq!(stored.as_str(), text.trim().to_lowercase());
        assert!(!hides_a_character(&stored.to_string()), "{stored:?}");
    }
    let Ok(email) = Email::parse(text) else {
        return;
    };
    // What `Email` promises: trimmed and lower-cased, `local@domain.tld`,
    // without whitespace, control characters, specials or invisible
    // characters, at most 254 bytes.
    let value = email.as_str();
    assert_eq!(value, text.trim().to_lowercase());
    assert_eq!(value, value.to_lowercase(), "lower-cased once and for all");
    assert!(value.len() <= Email::MAX_LEN, "{value:?}");
    assert!(
        !value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || SPECIALS.contains(&c)),
        "{value:?}"
    );
    assert!(!hides_a_character(value), "{value:?}");
    assert!(!value.contains(char::REPLACEMENT_CHARACTER), "{value:?}");
    let (local, domain) = value.split_once('@').expect("an @");
    assert!(!local.is_empty() && !domain.contains('@'), "{value:?}");
    assert!(domain.split('.').count() >= 2, "{value:?}");
    assert!(
        domain.split('.').all(|label| !label.is_empty()),
        "{value:?}"
    );
    // The Postgres adapter reads a stored address back with `from_stored`.
    assert_eq!(Email::parse(value).ok(), Some(email.clone()));
    assert_eq!(Email::from_stored(value).ok(), Some(email.clone()));
    assert_eq!(email.to_string(), value, "people see it as it is");
});
