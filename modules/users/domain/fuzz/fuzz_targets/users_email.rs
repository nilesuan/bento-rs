//! A user's email address, as a client sends it when it signs up or
//! changes it.
#![no_main]

use libfuzzer_sys::fuzz_target;
use users_domain::Email;

/// What `Email` refuses, so that a header holds one mailbox.
const SPECIALS: [char; 11] = ['<', '>', '"', '(', ')', ',', ';', ':', '[', ']', '\\'];

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(email) = Email::parse(text) else {
        return;
    };
    // What `Email` promises: trimmed and lower-cased, `local@domain.tld`,
    // without whitespace, control characters or specials, at most 254
    // bytes.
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
    let (local, domain) = value.split_once('@').expect("an @");
    assert!(!local.is_empty() && !domain.contains('@'), "{value:?}");
    assert!(domain.split('.').count() >= 2, "{value:?}");
    assert!(
        domain.split('.').all(|label| !label.is_empty()),
        "{value:?}"
    );
    // The Postgres adapter reads a stored address back with `parse`.
    assert_eq!(Email::parse(value).ok(), Some(email.clone()));
});
