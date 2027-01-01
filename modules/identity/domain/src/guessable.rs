//! Whether a new password is easy to guess (ADR 0229).
//!
//! Length alone does not make a password strong: `password12345678` is
//! among the first that anyone tries. So one that many people have used is
//! refused, and [zxcvbn](https://docs.rs/zxcvbn) reads the others as an
//! attacker does: as words, names, dates, rows of keys and repeats, each of
//! which takes so many guesses.

use std::iter;

use sha2::{Digest, Sha256};
use zxcvbn::{
    Entropy,
    matching::{Match, patterns::MatchPattern},
    zxcvbn,
};

use crate::{NewPassword, judged_part::judged_chars};

/// The first 64 bits of the SHA-256 of each of the 3,000 most used passwords
/// of 15 characters or more, in lowercase: their fingerprints, since the
/// passwords are no words to have in a repository. ADR 0229 says where they
/// come from, and how to make them again.
const COMMON: &str = include_str!("common_passwords.txt");

/// How many guesses a password must take, at the least: as many as zxcvbn
/// gives 3 of its 4 points for.
const LEAST_GUESSES: u64 = 100_000_005;

/// What somebody who aims at one person tries first: their address, their
/// name, and what the service is called.
///
/// Not `Debug`: they say who somebody is.
#[derive(Clone, Default)]
pub struct KnownWords {
    /// Each text as a whole, and both sides of the `@` in an address.
    texts: Vec<String>,
    words: Vec<String>,
}

impl KnownWords {
    /// How much of a text counts. Nothing longer is an address or a name,
    /// and a request may bring anything for one.
    const MOST_CHARS: usize = 254;
    /// Anything shorter, such as `of`, says nothing about whose password it
    /// is.
    const LEAST_CHARS: usize = 3;

    /// These, and `texts` with every word in them.
    #[must_use]
    pub fn with<'a>(&self, texts: impl IntoIterator<Item = &'a str>) -> Self {
        let mut known = self.clone();
        let long_enough = |text: &&str| text.chars().count() >= Self::LEAST_CHARS;
        for text in texts {
            let text = lowercase(text.chars().take(Self::MOST_CHARS));
            let sides = text.split('@').chain(iter::once(text.as_str()));
            let words = text.split(|c: char| !c.is_alphanumeric());
            known
                .texts
                .extend(sides.filter(long_enough).map(str::to_owned));
            known
                .words
                .extend(words.filter(long_enough).map(str::to_owned));
        }
        known
    }

    /// `text` without what it holds of the texts, the longest first.
    fn taken_out_of(&self, text: &str) -> String {
        let mut texts: Vec<&String> = self.texts.iter().collect();
        texts.sort_by_key(|known| std::cmp::Reverse(known.len()));
        texts
            .into_iter()
            .fold(text.to_owned(), |left, known| left.replace(known, ""))
    }

    /// Whether `part` of a password is one of the words, however it is
    /// written: backwards, or with a `0` for an `o`.
    fn hold(&self, part: &Match) -> bool {
        match &part.pattern {
            MatchPattern::Dictionary(found) => self.words.contains(&found.matched_word),
            MatchPattern::Repeat(repeat) => repeat.base_matches.iter().any(|part| self.hold(part)),
            _ => false,
        }
    }
}

/// Why a new password is refused. Each says how to choose a better one, and
/// none repeats the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Weakness {
    #[error(
        "passwords must be {min} to {max} characters long",
        min = NewPassword::MIN_CHARS,
        max = NewPassword::MAX_CHARS
    )]
    Length,
    /// It is made of [`KnownWords`], or of little else.
    #[error(
        "this password is easy to guess, since it is made of your email address, your name or \
         the name of this service: choose another, such as four random words"
    )]
    Known,
    /// It, or most of it, is a password, a word or a name that many people
    /// use.
    #[error(
        "this password is easy to guess, since it is made of a password, a word or a name that \
         many people use: choose another, such as four random words"
    )]
    Common,
    /// Most of it repeats itself, or follows a pattern.
    #[error(
        "this password is easy to guess, since it repeats itself or follows a pattern, such as \
         a date or a row of keys: choose another, such as four random words"
    )]
    Pattern,
}

/// Why the password that somebody `typed` is easy to guess for who knows
/// `known`, or `None` when it is not.
///
/// What is known counts for nothing, and the rest is read twice, and must be
/// hard to guess both ways: as it is, and by its letters and digits alone,
/// since people put a mark or two between and after the words that they
/// choose. Capitals count for nothing either.
pub(crate) fn weakness(typed: &str, known: &KnownWords) -> Option<Weakness> {
    let text = lowercase(typed.chars());
    if is_common(&text) || is_common(&letters_and_digits(&text)) {
        return Some(Weakness::Common);
    }
    let rest = known.taken_out_of(&text);
    // Ten guesses for each mark: which one it is, and where.
    let marks = 10_u64.saturating_pow(marks(&rest));
    let easy = [(letters_and_digits(&rest), marks), (rest.clone(), 1)]
        .into_iter()
        .find_map(|(rest, marks)| {
            let estimate = estimate(&rest, known);
            let parts = estimate.sequence();
            let easy = guesses(parts, known).saturating_mul(marks) < LEAST_GUESSES;
            easy.then(|| reason(parts, known))
        })?;
    Some(if rest == text { easy } else { Weakness::Known })
}

fn is_common(text: &str) -> bool {
    let fingerprint: String = Sha256::digest(text)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    COMMON.lines().any(|common| common == fingerprint)
}

/// What zxcvbn finds in as much of `text` as it can judge in time.
fn estimate(text: &str, known: &KnownWords) -> Entropy {
    let chars: Vec<char> = text.chars().collect();
    let judged: String = chars.iter().take(judged_chars(&chars)).collect();
    let words: Vec<&str> = known.words.iter().map(String::as_str).collect();
    zxcvbn(&judged, &words)
}

/// How many guesses reach the `parts` of a password, in any order. Words
/// that are `known` count for nothing.
///
/// zxcvbn's own total adds ten thousand times more for each part after the
/// second, so three easy ones, such as `Password`, `2026` and `!!!`, would
/// pass.
fn guesses(parts: &[Match], known: &KnownWords) -> u64 {
    let unknown = parts.iter().filter(|part| !known.hold(part));
    (1..).zip(unknown).fold(1, |total: u64, (place, part)| {
        let guesses = part.guesses.unwrap_or(u64::MAX);
        total.saturating_mul(place).saturating_mul(guesses)
    })
}

/// What makes the `parts` of an easy password easy.
fn reason(parts: &[Match], known: &KnownWords) -> Weakness {
    if parts.iter().any(|part| known.hold(part)) {
        return Weakness::Known;
    }
    // The first of the longest.
    let longest = parts.iter().rev().max_by_key(|part| part.j - part.i);
    match longest.map(|part| &part.pattern) {
        Some(MatchPattern::Dictionary(_)) => Weakness::Common,
        _ => Weakness::Pattern,
    }
}

/// How many characters of `text` are neither letters nor digits. One that
/// repeats the character before it does not count: `!!!` is one mark.
fn marks(text: &str) -> u32 {
    let before = iter::once(None).chain(text.chars().map(Some));
    let marks = text
        .chars()
        .zip(before)
        .filter(|&(c, before)| !c.is_alphanumeric() && before != Some(c));
    u32::try_from(marks.count()).unwrap_or(u32::MAX)
}

fn letters_and_digits(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn lowercase(chars: impl Iterator<Item = char>) -> String {
    chars.flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn known() -> KnownWords {
        let service = KnownWords::default().with(["bento", "https://app.acme-widgets.io"]);
        service.with(["Ada.Lovelace@example.com", "Ada Lovelace"])
    }

    #[test]
    fn what_many_people_use_is_easy_to_guess() {
        for easy in [
            // On the list: zxcvbn takes both.
            "30secondstomars",
            "102030405060708090",
            // Neither capitals nor a mark make it another one.
            "30SecondsToMars!",
            // A word that everybody knows, and what people add to it to
            // please a rule that asks for digits and marks.
            "Password2026!!!",
            "P@ssw0rd2026!!!",
            "Company@2026!!!",
            "manchester united",
        ] {
            assert_eq!(weakness(easy, &known()), Some(Weakness::Common), "{easy}");
        }
    }

    #[test]
    fn a_pattern_is_easy_to_guess() {
        for easy in [
            "!@#$%^&*()_+{}|",
            "zq3zq3zq3zq3zq3zq3",
            "bcdefghijklmnopq",
            "+++++++++++++++++",
        ] {
            assert_eq!(weakness(easy, &known()), Some(Weakness::Pattern), "{easy}");
        }
    }

    #[test]
    fn what_is_known_of_somebody_counts_for_nothing() {
        for easy in [
            "ada.lovelace@example.com",
            "ADA.LOVELACE@EXAMPLE.COM.1",
            "Ada Lovelace 1815!",
            "adalovelaceadalovelace",
            // Backwards, and with look-alikes.
            "ecalevol.ada2026",
            "l0vel4ce-4d4-ex4mple-2026",
            // The service, by its name and by where its web app is.
            "bento-bento-bento",
            "Acme-Widgets-2026!",
            "https://app.acme-widgets.io",
        ] {
            assert_eq!(weakness(easy, &known()), Some(Weakness::Known), "{easy}");
        }
        let hard = "ada correct horse battery";
        assert_eq!(weakness(hard, &known()), None, "the rest is hard enough");
    }

    /// Each part between two marks is a word that `KnownWords` would hold,
    /// but for the short ones, and the marks alone would be hard to guess.
    #[test]
    fn a_long_address_with_many_marks_is_known_as_a_whole() {
        let address = "a.b.c.d.e.f.g.h.i.j.k.l.m@o.p.q.r.example";
        let known = KnownWords::default().with([address]);

        for easy in [address, "A.B.C.D.E.F.G.H.I.J.K.L.M", "o.p.q.r.example-1"] {
            assert_eq!(weakness(easy, &known), Some(Weakness::Known), "{easy}");
        }
    }

    #[test]
    fn a_phrase_or_chance_is_hard_to_guess() {
        for hard in [
            "correct horse battery staple",
            "purple monkey dishwasher",
            "summer holiday 2026",
            "a brand new passphrase",
            "4@8({[<369!1|70$5+%2",
            "83920174650192837465",
            // Six letters would be few, but each mark between them counts.
            "x!#q$%z^&k*(w)p",
            "мой дядя самых честных правил",
            "私の秘密の言葉はとても長いです",
        ] {
            assert_eq!(weakness(hard, &known()), None, "{hard}");
        }
    }

    #[test]
    fn a_name_or_an_address_of_any_length_is_read_so_far() {
        let endless = "ada ".repeat(100_000);
        let known = KnownWords::default().with([endless.as_str(), "", "@", "é"]);

        assert!(known.words.len() <= KnownWords::MOST_CHARS);
        assert_eq!(known.texts.len(), 2, "one text, and its one side");
        assert_eq!(weakness("correct horse battery staple", &known), None);
    }

    #[test]
    fn the_list_holds_3_000_fingerprints() {
        let common: Vec<&str> = COMMON.lines().collect();
        let hex = |c: char| matches!(c, '0'..='9' | 'a'..='f');

        assert_eq!(common.len(), 3_000);
        assert!(common.is_sorted_by(|one, next| one < next), "each once");
        assert!(
            common
                .iter()
                .all(|line| line.len() == 16 && line.chars().all(hex))
        );
    }

    /// Ten milliseconds on an ordinary processor, the most that #532 allows,
    /// and ten times that here: this build is not optimised, and other tests
    /// run beside it. Unlimited, the first takes over half a second.
    #[test]
    fn no_password_takes_long_to_judge() {
        for slow in [
            "4@8({[<369!1|70$5+%2abc".repeat(6),
            "3212p4$$w0rdsword20808080808511511514679952343".repeat(3),
            "0123456789".repeat(13),
            "a".repeat(128),
        ] {
            let slow: String = slow.chars().take(NewPassword::MAX_CHARS).collect();
            let quickest = (0..5).map(|_| {
                let start = Instant::now();
                weakness(&slow, &known());
                start.elapsed()
            });
            let took = quickest.min().unwrap();
            assert!(took < Duration::from_millis(100), "{slow}: {took:?}");
        }
    }
}
