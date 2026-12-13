//! A page's cursor, as a client sends it back (`?after=`, `?before=`, and
//! GraphQL's `after` and `before`), and as a page gives it.
#![no_main]

use kernel::{Cursor, CursorKey, TimeAndId};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // Any text a client sends.
    if let Ok(text) = std::str::from_utf8(data)
        && let Ok(cursor) = Cursor::parse(text)
    {
        read_key(&cursor);
    }
    // Any kind and payload a key can encode: the cursor comes back as it
    // was given, and holds what the key put in it.
    if let Some((&kind, payload)) = data.split_first()
        && payload.len() <= Cursor::MAX_PAYLOAD
    {
        let given = Cursor::encode(kind, payload);
        let back = Cursor::parse(given.as_str()).expect("a cursor a page gave is read back");
        assert_eq!(back.payload(kind).expect("the kind it was given"), payload);
        read_key(&back);
    }
});

/// A key read from a cursor gives a cursor that reads back as the same key,
/// as `CursorKey` says.
fn read_key(cursor: &Cursor) {
    if let Ok(key) = TimeAndId::from_cursor(cursor) {
        let again = Cursor::parse(key.to_cursor().as_str()).expect("a key's cursor is read back");
        assert_eq!(
            TimeAndId::from_cursor(&again).expect("the same kind of key"),
            key
        );
    }
}
