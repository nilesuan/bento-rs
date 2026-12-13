//! A time, as text: RFC 3339 loosened, as JSON, GraphQL's `DateTime` and
//! the job queues hold it (`FromStr`); strict RFC 3339 and a date alone,
//! as a policy's conditions hold them.
#![no_main]

use kernel::{SecondsFormat, Timestamp};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let read = [
        text.parse::<Timestamp>(),
        Timestamp::parse_from_rfc3339(text),
        Timestamp::parse_from_ymd(text),
    ];
    for at in read.into_iter().flatten() {
        reads_back(at);
    }
});

/// A time written as RFC 3339 reads back as the same time.
fn reads_back(at: Timestamp) {
    let json = at.to_rfc3339_opts(SecondsFormat::AutoSi, true);
    assert_eq!(format!("{at:?}"), json, "Debug writes what JSON does");
    for text in [json, at.to_rfc3339_opts(SecondsFormat::Nanos, false)] {
        assert_eq!(text.parse::<Timestamp>(), Ok(at), "{text}");
        // A year of four digits, which strict RFC 3339 requires: one past
        // 0 to 9999 is written with a sign.
        if !text.starts_with(['+', '-']) {
            assert_eq!(Timestamp::parse_from_rfc3339(&text), Ok(at), "{text}");
        }
    }
}
