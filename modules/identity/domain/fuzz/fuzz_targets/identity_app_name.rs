//! What an app calls itself, in the document that it publishes
//! (`client_name`).
#![no_main]

use identity_domain::AppName;
use libfuzzer_sys::fuzz_target;

/// Some of the characters that people do not see as they are, which it
/// refuses. A test of the crate checks that it refuses them all.
const HIDDEN: [char; 14] = [
    '\u{ad}',
    '\u{61c}',
    '\u{200b}',
    '\u{200d}',
    '\u{2028}',
    '\u{202e}',
    '\u{2060}',
    '\u{2800}',
    '\u{3164}',
    '\u{f8ff}',
    '\u{fe0f}',
    '\u{feff}',
    '\u{fffd}',
    '\u{16fe4}',
];

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let sent = text.trim();
    let length = sent.chars().count();
    let Some(name) = AppName::parse(text) else {
        // Nobody misses a name that they could have read.
        let plain = |c: char| c.is_ascii_graphic() || c == ' ';
        assert!(
            length == 0 || length > AppName::MAX_CHARS || !sent.chars().all(plain),
            "{text:?}"
        );
        return;
    };
    // What `AppName` promises: what the app sent, trimmed, 1 to 60
    // characters, each of which people see as it is.
    assert_eq!(name.as_str(), sent);
    assert_eq!(name.to_string(), sent);
    assert!((1..=AppName::MAX_CHARS).contains(&length), "{sent:?}");
    assert!(!sent.chars().any(char::is_control), "{sent:?}");
    assert!(!sent.contains(HIDDEN), "{sent:?}");
    assert_eq!(AppName::parse(sent), Some(name));
});
