//! How much of a password is judged, proved: [`judged_chars`] never lets
//! zxcvbn work longer than [`MOST_WORK`] allows, and never judges less than
//! it could (ADR 0229). Too much, and whoever may set a password keeps a
//! processor busy with it; too little, and a strong password is refused for
//! how it begins.
//!
//! zxcvbn looks up every part of a text in its lists of words, once for each
//! way to read it: `4` and `@` may stand for `a`, `0` for `o`. So its work
//! grows with the square of the length, and with the number of ways, which
//! many different look-alikes multiply.
//!
//! `cargo xtask prove` checks the proof (ADR 0091). An ordinary build keeps
//! only the code. How to change a function that is proved:
//! docs/guides/prove-a-function.md.

use vstd::prelude::*;

verus! {

/// The most characters that are judged, whatever they are.
pub(crate) const MOST_CHARS: usize = 32;

/// The most that the ways to read a text, times the square of its length,
/// may come to.
pub(crate) const MOST_WORK: usize = 4096;

/// 1 if `text` holds `symbol`, and otherwise 0.
pub(crate) open spec fn held(text: Seq<char>, symbol: char) -> int {
    if text.contains(symbol) { 1 } else { 0 }
}

/// How many of a letter's look-alikes, of which a text holds `held`, it can
/// be read by: by any one of them, or else by itself alone.
pub(crate) open spec fn choices(held: int) -> int {
    if held == 0 { 1 } else { held }
}

/// In how many ways zxcvbn reads `text`: for each letter with more than one
/// look-alike, by any of those that `text` holds. It tries up to twice as
/// many, since `1`, `|` and `7` each stand for two letters.
pub(crate) open spec fn ways_to_read(text: Seq<char>) -> int {
    let a = choices(held(text, '4') + held(text, '@'));
    let c = choices(held(text, '(') + held(text, '{') + held(text, '[') + held(text, '<'));
    let g = choices(held(text, '6') + held(text, '9'));
    let i = choices(held(text, '1') + held(text, '!') + held(text, '|'));
    let l = choices(held(text, '1') + held(text, '|') + held(text, '7'));
    let s = choices(held(text, '$') + held(text, '5'));
    let t = choices(held(text, '+') + held(text, '7'));
    a * c * g * i * l * s * t
}

/// What it takes to judge the first `chars` characters of `text`.
pub(crate) open spec fn work(text: Seq<char>, chars: int) -> int {
    ways_to_read(text.take(chars)) * (chars * chars)
}

/// How many of the first characters of `text` are judged: all of them, up to
/// [`MOST_CHARS`], or as many as take no more than [`MOST_WORK`].
pub(crate) fn judged_chars(text: &[char]) -> (judged: usize)
    ensures
        judged <= text.len(),
        judged <= MOST_CHARS,
        work(text@, judged as int) <= MOST_WORK,
        forall|more: int|
            judged < more <= text.len() && more <= MOST_CHARS ==> work(text@, more) > MOST_WORK,
{
    let mut chars = if text.len() < MOST_CHARS { text.len() } else { MOST_CHARS };
    while chars > 0
        invariant
            chars <= text.len(),
            chars <= MOST_CHARS,
            forall|more: int|
                chars < more <= text.len() && more <= MOST_CHARS ==> work(text@, more) > MOST_WORK,
        decreases chars,
    {
        let ways = ways_to_read_first(text, chars);
        proof {
            assert(chars * chars <= 32 * 32) by (nonlinear_arith)
                requires
                    chars <= 32,
            ;
            assert(ways * (chars * chars) <= 576 * 1024) by (nonlinear_arith)
                requires
                    ways <= 576,
                    0 <= chars * chars <= 1024,
            ;
        }
        if ways * (chars * chars) <= MOST_WORK {
            return chars;
        }
        chars -= 1;
    }
    proof {
        assert(work(text@, 0) == 0) by (nonlinear_arith);
    }
    0
}

/// `ways_to_read` of the first `chars` characters of `text`.
fn ways_to_read_first(text: &[char], chars: usize) -> (ways: usize)
    requires
        chars <= text.len(),
    ensures
        ways == ways_to_read(text@.take(chars as int)),
        ways <= 576,
{
    let a = or_one(count(text, chars, '4') + count(text, chars, '@'));
    let c = or_one(
        count(text, chars, '(') + count(text, chars, '{') + count(text, chars, '[')
            + count(text, chars, '<'),
    );
    let g = or_one(count(text, chars, '6') + count(text, chars, '9'));
    let i = or_one(count(text, chars, '1') + count(text, chars, '!') + count(text, chars, '|'));
    let l = or_one(count(text, chars, '1') + count(text, chars, '|') + count(text, chars, '7'));
    let s = or_one(count(text, chars, '$') + count(text, chars, '5'));
    let t = or_one(count(text, chars, '+') + count(text, chars, '7'));
    proof {
        assert(a * c <= 8) by (nonlinear_arith)
            requires
                a <= 2,
                c <= 4,
        ;
        assert(a * c * g <= 16) by (nonlinear_arith)
            requires
                a * c <= 8,
                g <= 2,
        ;
        assert(a * c * g * i <= 48) by (nonlinear_arith)
            requires
                a * c * g <= 16,
                i <= 3,
        ;
        assert(a * c * g * i * l <= 144) by (nonlinear_arith)
            requires
                a * c * g * i <= 48,
                l <= 3,
        ;
        assert(a * c * g * i * l * s <= 288) by (nonlinear_arith)
            requires
                a * c * g * i * l <= 144,
                s <= 2,
        ;
        assert(a * c * g * i * l * s * t <= 576) by (nonlinear_arith)
            requires
                a * c * g * i * l * s <= 288,
                t <= 2,
        ;
    }
    a * c * g * i * l * s * t
}

/// `choices`.
fn or_one(held: usize) -> (choices: usize)
    requires
        held <= 4,
    ensures
        choices == self::choices(held as int),
        1 <= choices <= 4,
        choices <= held || choices == 1,
{
    if held == 0 { 1 } else { held }
}

/// `held`, by the first `chars` characters of `text`.
fn count(text: &[char], chars: usize, symbol: char) -> (count: usize)
    requires
        chars <= text.len(),
    ensures
        count == held(text@.take(chars as int), symbol),
        count <= 1,
{
    let mut at = 0;
    while at < chars
        invariant
            at <= chars <= text.len(),
            forall|earlier: int| 0 <= earlier < at ==> text[earlier] != symbol,
        decreases chars - at,
    {
        match text.get(at) {
            Some(here) if *here == symbol => {
                assert(text@.take(chars as int)[at as int] == symbol);
                return 1;
            },
            _ => at += 1,
        }
    }
    0
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;

    fn judged(text: &str) -> usize {
        judged_chars(&text.chars().collect::<Vec<_>>())
    }

    #[test]
    fn an_ordinary_password_is_judged_whole() {
        assert_eq!(judged("correct horse battery staple"), 28);
        assert_eq!(judged("P@ssw0rd2026!!!"), 15);
        assert_eq!(judged(""), 0);
    }

    #[test]
    fn a_long_one_is_judged_up_to_32_characters() {
        assert_eq!(judged(&"a".repeat(33)), 32);
        assert_eq!(judged(&"abcdefghij".repeat(12)), 32);
    }

    /// Every look-alike there is, over and over: 576 ways to read it.
    #[test]
    fn one_with_many_look_alikes_is_judged_up_to_what_takes_too_long() {
        let hostile = "4@({[<69!1|7$5+".repeat(8);
        assert_eq!(judged(&hostile), 10);
        let hostile: Vec<char> = hostile.chars().collect();
        assert_eq!(ways_to_read_first(&hostile, 10), 32);
        assert_eq!(ways_to_read_first(&hostile, 15), 576);
    }

    /// Eight are as many as it takes for what nobody can read to pass: ten
    /// guesses for each.
    #[test]
    fn eight_characters_are_judged_whatever_they_are() {
        let look_alikes: Vec<char> = "4@({[<691!|7$5+".chars().collect();
        // Each set of eight different ones, in the order they stand in: no
        // other eight can be read in more ways.
        for set in 0_u32..1 << look_alikes.len() {
            let held = look_alikes.iter().enumerate();
            let held = held.filter(|(at, _)| set >> at & 1 == 1);
            let eight: Vec<char> = held.map(|(_, c)| *c).collect();
            if eight.len() == 8 {
                assert_eq!(judged_chars(&eight), 8, "{eight:?}");
            }
        }
    }
}
