//! Reading the header that holds a webhook's signatures, and the time that
//! was signed, proved. Whoever sends a request writes both, and a signature
//! that is found where there is none, or a time that counts when it should
//! not, would let their request in.
//!
//! `cargo xtask prove` checks that [`values_of`] finds each part of a header
//! that begins with a prefix, whole, and no other, and that [`timing`] reads
//! digits alone and never takes a time outside its window (ADR 0091). An
//! ordinary build keeps only the code. How to change a function that is
//! proved: docs/guides/prove-a-function.md.

use vstd::prelude::*;

verus! {

/// Whether `start..end` is a whole part of `header`, where `separator` is
/// between two parts: nothing of it is left out, and no other part is in it.
pub(crate) open spec fn is_part(header: Seq<u8>, separator: u8, start: int, end: int) -> bool {
    &&& 0 <= start <= end <= header.len()
    &&& start == 0 || header[start - 1] == separator
    &&& end == header.len() || header[end] == separator
    &&& forall|i: int| start <= i < end ==> #[trigger] header[i] != separator
}

/// Whether `start..end` of `header` begins with `prefix`.
pub(crate) open spec fn begins(header: Seq<u8>, start: int, end: int, prefix: Seq<u8>) -> bool {
    &&& start + prefix.len() <= end
    &&& forall|i: int| 0 <= i < prefix.len() ==> header[start + i] == #[trigger] prefix[i]
}

/// Whether `found` is where a value of `prefix` is: a whole part that begins
/// with it, without it.
pub(crate) open spec fn is_value(
    header: Seq<u8>,
    separator: u8,
    prefix: Seq<u8>,
    found: (usize, usize),
) -> bool {
    &&& prefix.len() <= found.0
    &&& is_part(header, separator, found.0 - prefix.len(), found.1 as int)
    &&& begins(header, found.0 - prefix.len(), found.1 as int, prefix)
}

/// Where the values of `prefix` are in `header`, whose parts have
/// `separator` between them: what follows the prefix in each part that begins
/// with it. In `t=1,v1=a,v0=b,v1=c`, those of `v1=` are `a` and `c`.
pub(crate) fn values_of(header: &[u8], separator: u8, prefix: &[u8]) -> (found: Vec<(usize, usize)>)
    ensures
        // Each is one.
        forall|k: int| 0 <= k < found.len() ==> is_value(header@, separator, prefix@, #[trigger] found[k]),
        // None is missed.
        forall|start: int, end: int| #[trigger]
            is_part(header@, separator, start, end) && begins(header@, start, end, prefix@) ==> exists|k: int|
                0 <= k < found.len() && #[trigger] found[k] == ((start + prefix.len()) as usize, end as usize),
        // None is there twice: each ends before the next begins.
        forall|j: int, k: int| 0 <= j < k < found.len() ==> (#[trigger] found[j]).1 < (#[trigger] found[k]).0,
{
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut start: usize = 0;
    let mut at: usize = 0;
    loop
        invariant
            start <= at <= header.len(),
            start == 0 || header[start - 1] == separator,
            forall|i: int| start <= i < at ==> #[trigger] header[i] != separator,
            forall|k: int| 0 <= k < found.len() ==> is_value(header@, separator, prefix@, #[trigger] found[k]),
            forall|k: int| 0 <= k < found.len() ==> (#[trigger] found[k]).1 < start,
            forall|j: int, k: int| 0 <= j < k < found.len() ==> (#[trigger] found[j]).1 < (#[trigger] found[k]).0,
            forall|from: int, to: int| from < start && #[trigger]
                is_part(header@, separator, from, to) && begins(header@, from, to, prefix@) ==> exists|k: int|
                    0 <= k < found.len() && #[trigger] found[k] == ((from + prefix.len()) as usize, to as usize),
        decreases header.len() - at,
    {
        let last = at >= header.len();
        let ends = match header.get(at) {
            Some(&byte) => byte == separator,
            None => true,
        };
        if !ends {
            at += 1;
            continue;
        }
        let ghost before = found@;
        if starts_with(header, start, at, prefix) {
            found.push((start + prefix.len(), at));
        }
        proof {
            // The part that ends here is the only one that begins after those
            // that `before` holds, and not after this place.
            assert forall|from: int, to: int| from <= at && #[trigger]
                is_part(header@, separator, from, to) && begins(header@, from, to, prefix@) implies exists|k: int|
                    0 <= k < found.len() && #[trigger] found[k] == ((from + prefix.len()) as usize, to as usize) by {
                let value = ((from + prefix.len()) as usize, to as usize);
                if from < start {
                    let k = choose|k: int| 0 <= k < before.len() && #[trigger] before[k] == value;
                    assert(found[k] == value);
                } else {
                    assert(from == start) by {
                        if from > start {
                            assert(header[from - 1] == separator);
                        }
                    }
                    assert(to == at) by {
                        if to < at {
                            assert(header[to] == separator);
                        }
                        if to > at {
                            assert(header[at as int] != separator);
                        }
                    }
                    assert(found[found.len() - 1] == value);
                }
            }
        }
        if last {
            return found;
        }
        at += 1;
        start = at;
    }
}

/// Whether `start..end` of `header` begins with `prefix`. `false` where there
/// is no such place.
fn starts_with(header: &[u8], start: usize, end: usize, prefix: &[u8]) -> (found: bool)
    ensures
        start <= end <= header.len() ==> found == begins(header@, start as int, end as int, prefix@),
{
    if start > end || prefix.len() > end - start {
        return false;
    }
    let mut at: usize = 0;
    while let Some(&wanted) = prefix.get(at)
        invariant
            start <= end,
            start + prefix.len() <= end,
            at <= prefix.len(),
            end <= header.len() ==> forall|i: int| 0 <= i < at ==> header[start + i] == #[trigger] prefix[i],
        ensures
            at == prefix.len(),
        decreases prefix.len() - at,
    {
        match header.get(start + at) {
            Some(&byte) => {
                if byte != wanted {
                    assert(header[start + at] != prefix[at as int]);
                    return false;
                }
            },
            None => return false,
        }
        at += 1;
    }
    true
}

/// How far the time that a sender signed may be from the server's, in
/// seconds, either way.
pub(crate) const WINDOW: i64 = 300;

/// The most digits of a time. Eleven reach the year 5138.
pub(crate) const MOST_DIGITS: usize = 11;

/// What a time that a sender wrote is worth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Structural)]
pub(crate) enum Timing {
    /// It is no time.
    Unreadable,
    /// It is more than [`WINDOW`] ahead of the server's.
    Early,
    /// It is more than [`WINDOW`] behind.
    Late,
    InTime,
}

/// Whether `text` writes a time: digits alone, one at least and
/// [`MOST_DIGITS`] at most.
pub(crate) open spec fn is_time(text: Seq<u8>) -> bool {
    &&& 1 <= text.len() <= MOST_DIGITS
    &&& forall|i: int| 0 <= i < text.len() ==> 0x30 <= #[trigger] text[i] <= 0x39
}

/// The number that digits write.
pub(crate) open spec fn number(digits: Seq<u8>) -> int
    decreases digits.len(),
{
    if digits.len() == 0 {
        0
    } else {
        10 * number(digits.drop_last()) + (digits.last() - 0x30)
    }
}

/// What a time in seconds since 1970, as `text` writes it, is worth at `now`.
pub(crate) fn timing(text: &[u8], now: i64) -> (timing: Timing)
    ensures
        timing == if !is_time(text@) {
            Timing::Unreadable
        } else if number(text@) > now + WINDOW {
            Timing::Early
        } else if number(text@) < now - WINDOW {
            Timing::Late
        } else {
            Timing::InTime
        },
{
    let Some(at) = seconds(text) else {
        return Timing::Unreadable;
    };
    // Wider than either, so that no difference is too large for it.
    let ahead = at as i128 - now as i128;
    if ahead > WINDOW as i128 {
        Timing::Early
    } else if ahead < -(WINDOW as i128) {
        Timing::Late
    } else {
        Timing::InTime
    }
}

/// The number that `text` writes, if it writes a time.
fn seconds(text: &[u8]) -> (read: Option<i64>)
    ensures
        match read {
            Some(seconds) => is_time(text@) && seconds == number(text@),
            None => !is_time(text@),
        },
{
    if text.len() > MOST_DIGITS || text.is_empty() {
        return None;
    }
    let mut seconds: i64 = 0;
    let mut at: usize = 0;
    while let Some(&byte) = text.get(at)
        invariant
            1 <= text.len() <= MOST_DIGITS,
            at <= text.len(),
            forall|i: int| 0 <= i < at ==> 0x30 <= #[trigger] text[i] <= 0x39,
            seconds == number(text@.take(at as int)),
            0 <= seconds < power(at as nat),
        ensures
            at == text.len(),
        decreases text.len() - at,
    {
        if !byte.is_ascii_digit() {
            assert(!(0x30 <= text[at as int] <= 0x39));
            return None;
        }
        proof {
            lemma_power(at as nat, 10);
            assert(text@.take(at + 1).drop_last() =~= text@.take(at as int));
        }
        seconds = 10 * seconds + (byte - 0x30) as i64;
        at += 1;
    }
    assert(text@.take(text.len() as int) =~= text@);
    Some(seconds)
}

/// Ten to the power of `digits`.
spec fn power(digits: nat) -> int
    decreases digits,
{
    if digits == 0 {
        1
    } else {
        10 * power((digits - 1) as nat)
    }
}

/// It grows with `digits`, and is 10,000,000,000 for 10 of them.
proof fn lemma_power(digits: nat, most: nat)
    requires
        digits <= most,
        most <= 10,
    ensures
        1 <= power(digits) <= 10_000_000_000,
    decreases digits,
{
    reveal_with_fuel(power, 12);
}

} // verus!

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn read<'h>(header: &'h str, separator: char, prefix: &str) -> Vec<&'h str> {
        let separator = u8::try_from(separator).expect("ASCII");
        values_of(header.as_bytes(), separator, prefix.as_bytes())
            .into_iter()
            .map(|(from, to)| header.get(from..to).expect("whole characters"))
            .collect()
    }

    #[test]
    fn finds_every_value_of_a_prefix_and_no_other() {
        let stripe = "t=1492774577,v1=5257a8,v1=38c9f7,v0=6ffbb5,secret=whsec_***v1=,payload=a2";
        for (header, separator, prefix, values) in [
            (stripe, ',', "v1=", vec!["5257a8", "38c9f7"]),
            (stripe, ',', "t=", vec!["1492774577"]),
            (stripe, ',', "v2=", vec![]),
            ("v1a,YWE= v1,YmI= v2a,Y2M=", ' ', "v1,", vec!["YmI="]),
            // Never within a part, nor over two.
            (" v1,YWE=", ' ', "v1,", vec!["YWE="]),
            ("xv1,YWE=", ' ', "v1,", vec![]),
            ("v 1,YWE=", ' ', "v1,", vec![]),
            ("v1", ' ', "v1,", vec![]),
            ("v1,", ' ', "v1,", vec![""]),
            ("", ' ', "v1,", vec![]),
            ("  ", ' ', "v1,", vec![]),
            ("v1,a  v1,b ", ' ', "v1,", vec!["a", "b"]),
        ] {
            assert_eq!(read(header, separator, prefix), values, "{header:?}");
        }
    }

    #[test]
    fn a_time_counts_for_five_minutes_either_way() {
        let now = 1_800_000_000;
        for (text, worth) in [
            ("1800000000", Timing::InTime),
            ("1799999700", Timing::InTime),
            ("1799999699", Timing::Late),
            ("1800000300", Timing::InTime),
            ("1800000301", Timing::Early),
            ("0", Timing::Late),
            ("01800000000", Timing::InTime),
            ("99999999999", Timing::Early),
            ("", Timing::Unreadable),
            ("180000000000", Timing::Unreadable),
            ("-1800000000", Timing::Unreadable),
            ("+1800000000", Timing::Unreadable),
            ("1800000000 ", Timing::Unreadable),
            ("1800000000.0", Timing::Unreadable),
            ("18e8", Timing::Unreadable),
            ("١٨٠٠", Timing::Unreadable),
        ] {
            assert_eq!(timing(text.as_bytes(), now), worth, "{text:?}");
        }
        assert_eq!(timing(b"99999999999", i64::MIN), Timing::Early);
        assert_eq!(timing(b"0", i64::MAX), Timing::Late);
    }

    proptest! {
        #[test]
        fn the_values_are_those_that_splitting_the_header_gives(
            header in "[av1,= ]{0,24}",
            prefix in "[av1,=]{0,3}",
        ) {
            for separator in [',', ' '] {
                // A prefix that holds the separator begins no part.
                let expected: Vec<&str> = header
                    .split(separator)
                    .filter_map(|part| part.strip_prefix(prefix.as_str()))
                    .collect();
                prop_assert_eq!(read(&header, separator, &prefix), expected);
            }
        }

        #[test]
        fn a_time_is_read_as_the_standard_library_reads_it(
            text in "[0-9]{0,13}",
            now in 0..100_000_000_000i64,
        ) {
            let expected = match text.parse::<i64>() {
                Ok(_) if text.len() > MOST_DIGITS => Timing::Unreadable,
                Ok(at) if at < now - WINDOW => Timing::Late,
                Ok(at) if at > now + WINDOW => Timing::Early,
                Ok(_) => Timing::InTime,
                Err(_) => Timing::Unreadable,
            };
            prop_assert_eq!(timing(text.as_bytes(), now), expected);
        }
    }
}
