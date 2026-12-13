//! Where a file's content is kept, as a stored record, or the payload of
//! the job that deletes the content, holds it.
#![no_main]

use files_domain::BlobKey;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Some(key) = BlobKey::parse(text) else {
        return;
    };
    // What `BlobKey` promises: 1 to 200 of `a-z0-9._-`, starting with a
    // letter or a digit, so every store keeps it as it is.
    let value = key.as_str();
    assert!(
        (1..=BlobKey::MAX_LENGTH).contains(&value.len()),
        "{value:?}"
    );
    assert!(
        value.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit()),
        "{value:?}"
    );
    assert!(
        value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)),
        "{value:?}"
    );
    // The Postgres adapter reads a stored key back with `parse`.
    assert_eq!(BlobKey::parse(value), Some(key.clone()));
});
