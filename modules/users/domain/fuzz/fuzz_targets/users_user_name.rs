//! A user's display name, as a client sends it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use users_domain::UserName;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(name) = UserName::parse(text) else {
        return;
    };
    // What `UserName` promises: trimmed, 1 to 100 characters, with no
    // control character or line break, U+2028 and U+2029 included.
    let value = name.as_str();
    assert_eq!(value, text.trim());
    assert!((1..=UserName::MAX_CHARS).contains(&value.chars().count()));
    assert!(!value.chars().any(char::is_control), "{value:?}");
    assert!(!value.contains(['\u{2028}', '\u{2029}']), "{value:?}");
    assert_eq!(UserName::parse(value).ok(), Some(name.clone()));
    // The Postgres adapter reads a stored name back with `from_stored`.
    assert_eq!(UserName::from_stored(value).ok(), Some(name.clone()));
});
