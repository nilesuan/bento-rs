//! A file's name, as an uploader sends it (`POST /api/v1/files`).
#![no_main]

use files_domain::FileName;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(name) = FileName::parse(text) else {
        return;
    };
    // What `FileName` promises.
    let value = name.as_str();
    assert_eq!(value, text.trim());
    assert!((1..=FileName::MAX_CHARS).contains(&value.chars().count()));
    assert!(
        !value.contains(['/', '\\']) && value != "." && value != "..",
        "a path: {value:?}"
    );
    assert!(!value.chars().any(char::is_control), "{value:?}");
    assert!(!value.chars().any(overrides_direction), "{value:?}");
    assert_eq!(FileName::parse(value).ok(), Some(name.clone()));
    // The Postgres adapter reads a stored name back with `from_stored`.
    assert_eq!(FileName::from_stored(value).ok(), Some(name.clone()));
});

fn overrides_direction(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}
