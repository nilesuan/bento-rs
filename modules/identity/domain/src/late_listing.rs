//! How long a late listing lists a revocation, proved: [`late_listing_ms`]
//! never lists for longer than what is left of the time the revocation's
//! entries would have lasted, nor than a revocation is kept, and lists
//! nothing once that time has passed (ADR 0093). Too long refuses tokens
//! that a revocation never stopped; too short, or nothing, lets a revoked
//! one back in.
//!
//! `cargo xtask prove` checks the proof (ADR 0091). An ordinary build keeps
//! only the code. How to change a function that is proved:
//! docs/guides/prove-a-function.md.

use vstd::prelude::*;

verus! {

/// How many milliseconds a job lists the sessions of a revocation that its
/// flow could not list: what is left of the time their entries would have
/// lasted, `left_ms`, but never more than `longest_ms`, how long a
/// revocation is kept. `None` when nothing is left to list.
pub fn late_listing_ms(left_ms: i64, longest_ms: i64) -> (listed: Option<i64>)
    ensures
        match listed {
            Some(ms) => {
                &&& 0 < ms
                &&& ms <= left_ms
                &&& ms <= longest_ms
                &&& (ms == left_ms || ms == longest_ms)
            },
            None => left_ms <= 0 || longest_ms <= 0,
        },
{
    if left_ms <= 0 || longest_ms <= 0 {
        None
    } else if left_ms <= longest_ms {
        Some(left_ms)
    } else {
        Some(longest_ms)
    }
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_AND_A_MINUTE: i64 = 61 * 60 * 1_000;

    #[test]
    fn lists_for_what_is_left_and_never_longer_than_a_revocation_is_kept() {
        assert_eq!(late_listing_ms(1, HOUR_AND_A_MINUTE), Some(1));
        assert_eq!(late_listing_ms(600_000, HOUR_AND_A_MINUTE), Some(600_000));
        assert_eq!(
            late_listing_ms(HOUR_AND_A_MINUTE, HOUR_AND_A_MINUTE),
            Some(HOUR_AND_A_MINUTE)
        );
        assert_eq!(
            late_listing_ms(i64::MAX, HOUR_AND_A_MINUTE),
            Some(HOUR_AND_A_MINUTE),
            "a payload whose end is far ahead"
        );
    }

    #[test]
    fn lists_nothing_once_the_time_has_passed() {
        assert_eq!(late_listing_ms(0, HOUR_AND_A_MINUTE), None);
        assert_eq!(late_listing_ms(-1, HOUR_AND_A_MINUTE), None);
        assert_eq!(late_listing_ms(i64::MIN, HOUR_AND_A_MINUTE), None);
        assert_eq!(late_listing_ms(600_000, 0), None, "nothing is kept");
    }
}
