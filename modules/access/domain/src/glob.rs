//! Wildcard matching, proved: [`glob`] returns exactly what `pattern_matches`
//! says, for every pattern and text. It decides which policies apply to a
//! request, so a bug here is a hole in who may do what.
//!
//! `cargo xtask prove` checks the proof (ADR 0091). An ordinary build keeps
//! only the code: it drops each contract, `spec fn`, `proof fn`, `proof`
//! block, and loop's `invariant` and `decreases`. How to change a function
//! that is proved: docs/guides/prove-a-function.md.

use vstd::prelude::*;

verus! {

#[derive(Debug, Clone, Copy, PartialEq, Eq, Structural)]
pub(crate) enum Glob {
    Char(char),
    AnyRun,
    AnyChar,
}

/// Whether two characters count as the same.
pub(crate) open spec fn same_char(a: char, b: char, ignore_case: bool) -> bool {
    if ignore_case {
        vstd::std_specs::char::to_ascii_lowercase(a) == vstd::std_specs::char::to_ascii_lowercase(b)
    } else {
        a == b
    }
}

/// What a pattern means: `*` matches any run of characters, none included,
/// `?` any one character, and any other character matches itself.
pub(crate) open spec fn pattern_matches(pattern: Seq<Glob>, text: Seq<char>, ignore_case: bool) -> bool
    decreases pattern.len(),
{
    if pattern.len() == 0 {
        text.len() == 0
    } else {
        match pattern[0] {
            Glob::AnyRun => exists|n: int|
                0 <= n <= text.len() && pattern_matches(pattern.skip(1), #[trigger] text.skip(n), ignore_case),
            Glob::AnyChar => text.len() > 0 && pattern_matches(pattern.skip(1), text.skip(1), ignore_case),
            Glob::Char(c) => text.len() > 0 && same_char(c, text[0], ignore_case)
                && pattern_matches(pattern.skip(1), text.skip(1), ignore_case),
        }
    }
}

/// Whether the pattern from `after` matches the text from some place later than `taken`.
spec fn matches_later(pattern: Seq<Glob>, text: Seq<char>, after: int, taken: int, ignore_case: bool) -> bool {
    exists|n: int|
        taken < n <= text.len() && #[trigger] pattern_matches(pattern.skip(after), text.skip(n), ignore_case)
}

/// Anything but a `*` takes exactly one character.
proof fn lemma_one_character(pattern: Seq<Glob>, text: Seq<char>, p: int, t: int, ignore_case: bool)
    requires
        0 <= p < pattern.len(),
        0 <= t <= text.len(),
        pattern[p] != Glob::AnyRun,
    ensures
        pattern_matches(pattern.skip(p), text.skip(t), ignore_case) == (t < text.len()
            && (pattern[p] matches Glob::Char(c) ==> same_char(c, text[t], ignore_case))
            && pattern_matches(pattern.skip(p + 1), text.skip(t + 1), ignore_case)),
{
    assert(pattern.skip(p).skip(1) =~= pattern.skip(p + 1));
    if t < text.len() {
        assert(text.skip(t).skip(1) =~= text.skip(t + 1));
    }
}

/// A `*` matches if and only if what follows it matches from here or from some place later.
proof fn lemma_star(pattern: Seq<Glob>, text: Seq<char>, p: int, t: int, ignore_case: bool)
    requires
        0 <= p < pattern.len(),
        0 <= t <= text.len(),
        pattern[p] == Glob::AnyRun,
    ensures
        pattern_matches(pattern.skip(p), text.skip(t), ignore_case) == (pattern_matches(
            pattern.skip(p + 1),
            text.skip(t),
            ignore_case,
        ) || matches_later(pattern, text, p + 1, t, ignore_case)),
{
    let here = text.skip(t);
    assert(pattern.skip(p).skip(1) =~= pattern.skip(p + 1));
    assert forall|n: int| 0 <= n <= here.len() implies #[trigger] here.skip(n) == text.skip(t + n) by {}
    if pattern_matches(pattern.skip(p), here, ignore_case) {
        let n = choose|n: int|
            0 <= n <= here.len() && pattern_matches(
                pattern.skip(p).skip(1),
                #[trigger] here.skip(n),
                ignore_case,
            );
    }
    if pattern_matches(pattern.skip(p + 1), here, ignore_case) {
        assert(pattern_matches(pattern.skip(p).skip(1), here.skip(0), ignore_case));
    }
    if matches_later(pattern, text, p + 1, t, ignore_case) {
        let n = choose|n: int|
            t < n <= text.len() && #[trigger] pattern_matches(pattern.skip(p + 1), text.skip(n), ignore_case);
        assert(pattern_matches(pattern.skip(p).skip(1), here.skip(n - t), ignore_case));
    }
}

/// A stretch with no `*` takes exactly as many characters as it is long.
proof fn lemma_no_star(pattern: Seq<Glob>, text: Seq<char>, after: int, p: int, n: int, ignore_case: bool)
    requires
        0 <= after <= p <= pattern.len(),
        0 <= n <= text.len(),
        forall|k: int| after <= k < p ==> pattern[k] != Glob::AnyRun,
        pattern_matches(pattern.skip(after), text.skip(n), ignore_case),
    ensures
        n + (p - after) <= text.len(),
        pattern_matches(pattern.skip(p), text.skip(n + (p - after)), ignore_case),
    decreases p - after,
{
    if after < p {
        lemma_one_character(pattern, text, after, n, ignore_case);
        lemma_no_star(pattern, text, after + 1, p, n + 1, ignore_case);
    }
}

/// When a later start of the last `*` matches, so does the pattern from `p`, from later than `t`.
proof fn lemma_later_start(
    pattern: Seq<Glob>,
    text: Seq<char>,
    after: int,
    taken: int,
    p: int,
    t: int,
    ignore_case: bool,
)
    requires
        0 <= after <= p <= pattern.len(),
        0 <= taken <= t <= text.len(),
        t - taken == p - after,
        forall|k: int| after <= k < p ==> pattern[k] != Glob::AnyRun,
        matches_later(pattern, text, after, taken, ignore_case),
    ensures
        matches_later(pattern, text, p, t, ignore_case),
{
    let n = choose|n: int|
        taken < n <= text.len() && #[trigger] pattern_matches(pattern.skip(after), text.skip(n), ignore_case);
    lemma_no_star(pattern, text, after, p, n, ignore_case);
}

/// With no text left, the rest of the pattern matches if and only if it is all `*`.
proof fn lemma_no_text_left(pattern: Seq<Glob>, text: Seq<char>, p: int, ignore_case: bool)
    requires
        0 <= p <= pattern.len(),
    ensures
        pattern_matches(pattern.skip(p), text.skip(text.len() as int), ignore_case) == (forall|k: int|
            p <= k < pattern.len() ==> pattern[k] == Glob::AnyRun),
    decreases pattern.len() - p,
{
    if p < pattern.len() {
        lemma_no_text_left(pattern, text, p + 1, ignore_case);
        if pattern[p] == Glob::AnyRun {
            lemma_star(pattern, text, p, text.len() as int, ignore_case);
        }
    }
}

/// Wildcard matching in linear space: on a mismatch, go back to the last
/// `*` and let it swallow one more character.
pub(crate) fn glob(pattern: &[Glob], text: &[char], ignore_case: bool) -> bool
    returns
        pattern_matches(pattern@, text@, ignore_case),
{
    let same = |a: char, b: char| -> (same: bool)
        ensures
            same == same_char(a, b, ignore_case),
    {
        if ignore_case {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    };
    let (mut p, mut t) = (0, 0);
    // The pattern position after the last `*`, and how much text it has taken.
    let mut last_star: Option<(usize, usize)> = None;
    proof {
        assert(pattern@.skip(0) =~= pattern@);
        assert(text@.skip(0) =~= text@);
    }
    while let Some(&character) = text.get(t)
        invariant
            t <= text.len(),
            p <= pattern.len(),
            last_star matches Some((after, taken)) ==> {
                &&& after <= p
                &&& t - taken == p - after
                &&& forall|k: int| after <= k < p ==> pattern[k] != Glob::AnyRun
            },
            // The text matches if and only if it still can from here, or from
            // a later start of the last `*`.
            pattern_matches(pattern@, text@, ignore_case) == (pattern_matches(
                pattern@.skip(p as int),
                text@.skip(t as int),
                ignore_case,
            ) || (last_star matches Some((after, taken)) && matches_later(
                pattern@,
                text@,
                after as int,
                taken as int,
                ignore_case,
            ))),
            forall|a: char, b: char| #[trigger] same.requires((a, b)),
            forall|a: char, b: char, r: bool| #[trigger] same.ensures((a, b), r) ==> r == same_char(a, b, ignore_case),
        ensures
            t == text.len(),
        decreases
            match last_star { Some((after, _)) => pattern.len() - after, None => pattern.len() as int },
            match last_star { Some((_, taken)) => text.len() - taken, None => text.len() as int },
            text.len() - t,
    {
        proof {
            if p < pattern.len() {
                if pattern[p as int] == Glob::AnyRun {
                    lemma_star(pattern@, text@, p as int, t as int, ignore_case);
                    // A new `*` makes later starts of the last one pointless:
                    // whatever they could reach, it can reach as well.
                    if let Some((after, taken)) = last_star {
                        if matches_later(pattern@, text@, after as int, taken as int, ignore_case) {
                            lemma_later_start(
                                pattern@,
                                text@,
                                after as int,
                                taken as int,
                                p as int,
                                t as int,
                                ignore_case,
                            );
                            let n = choose|n: int|
                                t < n <= text.len() && #[trigger] pattern_matches(
                                    pattern@.skip(p as int),
                                    text@.skip(n),
                                    ignore_case,
                                );
                            lemma_star(pattern@, text@, p as int, n, ignore_case);
                        }
                    }
                } else {
                    lemma_one_character(pattern@, text@, p as int, t as int, ignore_case);
                }
            }
        }
        match pattern.get(p) {
            Some(Glob::AnyRun) => {
                last_star = Some((p + 1, t));
                p += 1;
            }
            Some(Glob::AnyChar) => {
                p += 1;
                t += 1;
            }
            Some(Glob::Char(c)) if same(*c, character) => {
                p += 1;
                t += 1;
            }
            _ => match last_star {
                Some((after, taken)) => {
                    p = after;
                    t = taken + 1;
                    last_star = Some((after, taken + 1));
                }
                None => return false,
            },
        }
    }
    proof {
        // All the text is used up, so no later start of the last `*` is left.
        if let Some((after, taken)) = last_star {
            if matches_later(pattern@, text@, after as int, taken as int, ignore_case) {
                lemma_later_start(pattern@, text@, after as int, taken as int, p as int, t as int, ignore_case);
            }
        }
        lemma_no_text_left(pattern@, text@, p as int, ignore_case);
        // The iterator below walks exactly the pieces from `p` on.
        let rest = pattern@.as_ref()[p..];
        assert forall|k: int| p <= k < pattern.len() implies *rest[k - p] == #[trigger] pattern[k] by {}
    }
    pattern.iter().skip(p).all(
        |glob| -> (star: bool)
            ensures
                star == (*glob == Glob::AnyRun),
            { *glob == Glob::AnyRun },
    )
}

} // verus!
