//! A recipient's address, which reaches the `To` header of an email: an
//! address that someone signed up with, for instance.
#![no_main]

use libfuzzer_sys::fuzz_target;
use notifications_domain::EmailAddress;

/// What `EmailAddress` refuses, so that a header holds one mailbox.
const SPECIALS: [char; 11] = ['<', '>', '"', '(', ')', ',', ';', ':', '[', ']', '\\'];

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(address) = EmailAddress::parse(text) else {
        return;
    };
    // What `EmailAddress` promises: `local@domain.tld`, without whitespace,
    // control characters or specials, at most 254 bytes.
    let value = address.as_str();
    assert!(value.len() <= EmailAddress::MAX_LEN, "{value:?}");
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
    assert_eq!(EmailAddress::parse(value).ok(), Some(address.clone()));
});
