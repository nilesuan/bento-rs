//! An email's subject line, which reaches the `Subject` header.
#![no_main]

use libfuzzer_sys::fuzz_target;
use notifications_domain::Subject;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(subject) = Subject::parse(text) else {
        return;
    };
    // What `Subject` promises: trimmed, 1 to 200 characters, and a single
    // line, so that it cannot carry another header.
    let value = subject.as_str();
    assert_eq!(value, text.trim());
    assert!((1..=Subject::MAX_CHARS).contains(&value.chars().count()));
    assert!(
        !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
        "{value:?}"
    );
    assert_eq!(Subject::parse(value).ok(), Some(subject.clone()));
    // The Postgres adapter reads a stored subject back with `from_stored`.
    assert_eq!(Subject::from_stored(value).ok(), Some(subject.clone()));
});
