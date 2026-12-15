//! A user's display name, as a client sends it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use users_domain::UserName;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let parsed = UserName::parse(text);
    if text.contains(['\u{2028}', '\u{2029}']) {
        assert!(parsed.is_err(), "{text:?}");
    }
    let Ok(name) = parsed else {
        return;
    };
    // What `UserName` promises: trimmed, 1 to 100 characters, with no
    // control character or line break, U+2028 and U+2029 included.
    let value = name.as_str();
    assert_eq!(value, text.trim());
    assert!((1..=UserName::MAX_CHARS).contains(&value.chars().count()));
    assert!(!value.chars().any(char::is_control), "{value:?}");
    assert!(!value.contains(['\u{2028}', '\u{2029}']), "{value:?}");
    // The Postgres adapter reads a stored name back with `parse`.
    assert_eq!(UserName::parse(value).ok(), Some(name.clone()));
});
