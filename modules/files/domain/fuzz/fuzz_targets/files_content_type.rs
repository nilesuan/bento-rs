//! A media type, as an uploader sends it (`Content-Type` on
//! `POST /api/v1/files`).
#![no_main]

use files_domain::ContentType;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(content_type) = ContentType::parse(text) else {
        return;
    };
    // What `ContentType` promises: at most its length, and a type and a
    // subtype, lowercased, which `essence` gives without the parameters.
    let value = content_type.as_str();
    assert!(value.len() <= ContentType::MAX_LENGTH, "{value:?}");
    let essence = content_type.essence();
    assert_eq!(essence, essence.to_ascii_lowercase());
    let (kind, subtype) = essence.split_once('/').expect("a type and a subtype");
    assert!(!kind.is_empty() && !subtype.is_empty(), "{essence:?}");
    assert!(!subtype.contains(['/', ';']), "{essence:?}");
    // The Postgres adapter reads a stored type back with `parse`.
    assert_eq!(ContentType::parse(value).ok(), Some(content_type.clone()));
});
