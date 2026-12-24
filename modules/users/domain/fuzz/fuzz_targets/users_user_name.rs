//! A user's display name, as a client sends it and as the database holds it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use users_domain::UserName;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // An earlier release may have stored one that breaks its line or
    // controls the direction of text (ADR 0127): what is read of it does
    // neither.
    if let Ok(stored) = UserName::from_stored(text) {
        assert!(!stored.as_str().contains(['\u{2028}', '\u{2029}']));
        assert!(!stored.as_str().contains(controls_direction), "{stored:?}");
    }
    let Ok(name) = UserName::parse(text) else {
        return;
    };
    // What `UserName` promises: what the client sent, trimmed, without what
    // controls the direction of text, or with U+FFFD in place of each where
    // it holds nothing else; 1 to 100 characters, with no control character
    // or line break, U+2028 and U+2029 included.
    let value = name.as_str();
    let mut kept = text.replace(controls_direction, "");
    if kept.trim().is_empty() {
        kept = text.replace(controls_direction, "\u{fffd}");
    }
    assert_eq!(value, kept.trim());
    assert!((1..=UserName::MAX_CHARS).contains(&value.chars().count()));
    assert!(!value.chars().any(char::is_control), "{value:?}");
    assert!(!value.contains(['\u{2028}', '\u{2029}']), "{value:?}");
    assert!(!value.contains(controls_direction), "{value:?}");
    assert_eq!(UserName::parse(value).ok(), Some(name.clone()));
    // The Postgres adapter reads a stored name back with `from_stored`.
    assert_eq!(UserName::from_stored(value).ok(), Some(name.clone()));
});

fn controls_direction(c: char) -> bool {
    matches!(
        c,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}
