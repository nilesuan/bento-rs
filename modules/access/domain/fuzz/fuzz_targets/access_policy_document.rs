//! A policy document, as an admin writes it through the API, and as the
//! Postgres adapter reads it back.
#![no_main]

use std::sync::LazyLock;

use access_domain::{Catalog, PolicyDocument, authorization::MODULE_ACCESS};
use libfuzzer_sys::fuzz_target;

/// The names a policy may use, of this module's alone: the fuzz target
/// depends on no other module.
static CATALOG: LazyLock<Catalog> =
    LazyLock::new(|| Catalog::new([MODULE_ACCESS]).expect("the access module's names"));

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(document) = PolicyDocument::parse(text) else {
        return;
    };
    // The canonical form, which the adapter stores as JSON text, fits the
    // limit and reads back as the same document.
    let canonical = document.to_value();
    let stored = canonical.to_string();
    assert!(stored.len() <= PolicyDocument::MAX_BYTES, "{stored}");
    assert_eq!(PolicyDocument::from_value(&canonical), Ok(document.clone()));
    assert_eq!(PolicyDocument::parse(&stored), Ok(document.clone()));
    // A document is checked against the catalog when it is written.
    let _ = CATALOG.validate(&document);
});
