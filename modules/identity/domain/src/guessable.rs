//! Whether a new password is easy to guess (ADR 0229).
//!
//! Length alone does not make a password strong: `password12345678` is
//! among the first that anyone tries. So one that many people have used is
//! refused, and [zxcvbn](https://docs.rs/zxcvbn) reads the others as an
//! attacker does: as words, names, dates, rows of keys and repeats, each of
//! which takes so many guesses.

use std::collections::BTreeSet;

use sha2::{Digest, Sha256};
use zxcvbn::{
    matching::{Match, patterns::MatchPattern},
    zxcvbn,
};

use crate::{KnownWords, NewPassword, judged_part::judged_chars, known_words::folded};

/// The first 64 bits of the SHA-256 of each of the 3,000 most used passwords
/// of 15 characters or more, in lowercase and without marks: their
/// fingerprints, since the passwords are no words to have in a repository.
/// One to a line, in order. ADR 0229 says where they come from, and how to
/// make them again.
const COMMON: &str = include_str!("common_passwords.txt");
/// How long a line of [`COMMON`] is, with its end, which Git may have
/// written as it is on Windows: 16 digits and one character, or two.
const LINE: usize = COMMON.len() / 3_000;

/// How many guesses a password must take, at the least: as many as zxcvbn
/// gives 3 of its 4 points for.
const LEAST_GUESSES: u64 = 100_000_000;
/// What zxcvbn gives a single character, and as much is enough for a known
/// word; and the least it gives any other part of a text. One that it reads
/// by itself may get fewer.
const GUESSES_FOR_ONE_CHARACTER: u64 = 10;
const LEAST_GUESSES_FOR_MORE: u64 = 50;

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
/// It must be hard to guess as a whole, as well as without the shift key,
/// and without any of what is known that it holds. Neither capitals nor
/// accents count for anything.
pub(crate) fn weakness(typed: &str, known: &KnownWords) -> Option<Weakness> {
    // One character may stand for many, such as `ﷺ`.
    let text: String = folded(typed).take(NewPassword::MAX_CHARS).collect();
    easy(&text, known)
        .or_else(|| {
            let unshifted: String = text.chars().map(unshifted).collect();
            let other = (unshifted != text).then_some(unshifted)?;
            easy(&other, known)
        })
        .or_else(|| {
            let rest = known.taken_out_of(&text);
            let other = (rest != text).then_some(rest)?;
            easy(&other, known).map(|_| Weakness::Known)
        })
}

/// Why `text` is easy to guess, or `None` when it is not.
///
/// It must be hard to guess in each way to read it: as it is; by its letters
/// and digits alone, since people put a mark or two after the words that they
/// choose, or the same one between all letters; and without what only makes
/// these longer, where they are [`squeezed`], or stand [`apart`].
fn easy(text: &str, known: &KnownWords) -> Option<Weakness> {
    let marks: BTreeSet<char> = text.chars().filter(|c| !c.is_alphanumeric()).collect();
    let for_marks = marks.iter().fold(1, |guesses: u64, _| {
        guesses.saturating_mul(GUESSES_FOR_ONE_CHARACTER)
    });
    let letters = without_marks(text);
    let (once, times) = squeezed(&judged(&letters)).unwrap_or_else(|| (letters.clone(), 1));
    let (rest, digits) = apart(&judged(&once), known).unwrap_or_else(|| (once.clone(), 1));
    let for_once = for_marks.saturating_mul(times);
    let mut ways = vec![
        (text.to_owned(), 1),
        (letters, for_marks),
        (once, for_once),
        (rest, for_once.saturating_mul(digits)),
    ];
    // Most passwords are the same in most of these ways.
    ways.dedup_by(|(way, _), (before, _)| way == before);
    ways.iter()
        .find_map(|(way, more)| easy_to_read(way, *more, known))
}

fn without_marks(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// `text` with each character once that stands there several times in a row,
/// and how often at the most: `abc` and 3 of `aaabbbccc`. `None` unless that
/// halves it.
fn squeezed(text: &str) -> Option<(String, u64)> {
    let chars: Vec<char> = text.chars().collect();
    let rows: Vec<&[char]> = chars.chunk_by(|one, next| one == next).collect();
    let longest = rows.iter().map(|row| row.len()).max()?;
    let once = rows.iter().filter_map(|row| row.first()).collect();
    (rows.len() * 2 <= chars.len()).then(|| (once, u64::try_from(longest).unwrap_or(u64::MAX)))
}

/// The letters of `text` without its digits, and how many guesses these take:
/// `abcd` of `a1b2c3d4`. `None` unless each has two turns or more, as many
/// at every turn, until the last is cut short: where a turn comes would be
/// one more thing to guess.
fn apart(text: &str, known: &KnownWords) -> Option<(String, u64)> {
    let turns: Vec<usize> = rows(text).iter().map(|row| row.chars().count()).collect();
    let pairs = || turns.iter().zip(turns.iter().skip(2));
    let as_before = pairs().take_while(|(before, turn)| before == turn).count();
    let cut_short = pairs()
        .next_back()
        .is_some_and(|(before, last)| before > last);
    let in_turns = as_before > 1 && as_before + usize::from(cut_short) == pairs().count();
    let (digits, letters): (String, String) = text.chars().partition(|c| c.is_numeric());
    in_turns.then(|| {
        let (digits, more) = squeezed(&digits).unwrap_or((digits, 1));
        let guesses = Reading::of(&digits, known).guesses;
        (letters, guesses.saturating_mul(more))
    })
}

/// Why `text` is easy to guess, where what is left out of it takes `more`
/// guesses, or `None` when it is not.
fn easy_to_read(text: &str, more: u64, known: &KnownWords) -> Option<Weakness> {
    if is_common(text) {
        return Some(Weakness::Common);
    }
    let repeated = repeated(text);
    let once = repeated.first().unwrap_or(&text);
    let reading = Reading::of(once, known);
    if reading.guesses.saturating_mul(more) >= LEAST_GUESSES {
        return None;
    }
    match reading.longest() {
        Some(Kind::Known) => Some(Weakness::Known),
        Some(Kind::Word) if once.len() == text.len() => Some(Weakness::Common),
        _ => Some(Weakness::Pattern),
    }
}

/// Each start of `text` that is all of it when it is said often enough, the
/// shortest first: `ab`, `abab` and `abababab` of the last of them.
fn repeated(text: &str) -> Vec<&str> {
    let starts = text.char_indices().map(|(at, _)| text.split_at(at).0);
    let starts = starts.filter(|start| {
        !start.is_empty()
            && text.len().is_multiple_of(start.len())
            && start.repeat(text.len() / start.len()) == text
    });
    starts.chain([text]).collect()
}

/// Whether many people use `text`, or what is left of it without up to four
/// digits at either end, also where that is typed more than once. Its marks
/// count for nothing.
fn is_common(text: &str) -> bool {
    let letters = without_marks(text);
    let digits = letters.chars().take(4).take_while(char::is_ascii_digit);
    let before = digits.count();
    let digits = letters
        .chars()
        .rev()
        .take(4)
        .take_while(char::is_ascii_digit);
    let after = digits.count();
    (0..=before).any(|before| {
        (0..=after).any(|after| {
            let left = letters.get(before..letters.len() - after);
            left.is_some_and(|left| repeated(left).into_iter().any(is_listed))
        })
    })
}

fn is_listed(text: &str) -> bool {
    let hash = Sha256::digest(text);
    let hex = hash.iter().take(8).map(|byte| format!("{byte:02x}"));
    let fingerprint: String = hex.collect();
    let (lines, _) = COMMON.as_bytes().as_chunks::<LINE>();
    let found = lines.binary_search_by(|line| {
        let listed = line.iter().take(fingerprint.len());
        listed.cmp(fingerprint.as_bytes())
    });
    found.is_ok()
}

/// The digit whose key types `c` with the shift key held, on most keyboards:
/// `1qaz@WSX` is `1qaz2wsx`.
fn unshifted(c: char) -> char {
    match c {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        _ => c,
    }
}

/// As much of `text`, from its start, as can be judged in time.
fn judged(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().take(judged_chars(&chars)).collect()
}

/// What a text is made of, as zxcvbn finds it.
struct Reading<'a> {
    known: &'a KnownWords,
    /// How many guesses reach all the parts, in any order.
    guesses: u64,
    /// Each part once: what comes again is no harder to guess.
    parts: Vec<(String, Kind)>,
}

/// What a part of a text is.
#[derive(Clone, Copy)]
enum Kind {
    /// One of the [`KnownWords`].
    Known,
    /// A word, a name or a password that many people use.
    Word,
    Other,
}

impl<'a> Reading<'a> {
    /// How often a part is read again by itself.
    const DEPTH: usize = 3;

    /// Reads what can be [`judged`] of `text`.
    fn of(text: &str, known: &'a KnownWords) -> Self {
        let mut reading = Self {
            known,
            guesses: 1,
            parts: Vec::new(),
        };
        reading.add_all(&judged(text), Self::DEPTH);
        reading
    }

    /// Adds the parts of `text`.
    ///
    /// zxcvbn has a total of its own, which will not do: it adds ten thousand
    /// guesses for the third part, and ten thousand times more for each one
    /// after that, so that `Password`, `2026` and `!!!` would pass together.
    /// To keep that total down, it also takes easy parts that stand side by
    /// side for chance. So whatever it takes for chance, and whatever it says
    /// is repeated, is read again by itself, and then, where it is chance
    /// still, in [`pieces`].
    fn add_all(&mut self, text: &str, depth: usize) {
        let estimate = zxcvbn(text, &self.known.plain());
        let parts = estimate.sequence();
        for part in parts {
            match (&part.pattern, depth.checked_sub(1)) {
                (MatchPattern::BruteForce, Some(depth)) if parts.len() > 1 => {
                    self.add_all(&part.token, depth);
                }
                (MatchPattern::BruteForce, Some(depth)) => match pieces(text) {
                    pieces if pieces.len() > 1 => {
                        for piece in pieces {
                            self.add_all(&piece, depth);
                        }
                    }
                    _ => self.add(part),
                },
                (MatchPattern::Repeat(repeat), Some(depth)) => {
                    self.add_all(&repeat.base_token, depth);
                    let times = u64::try_from(repeat.repeat_count).unwrap_or(u64::MAX);
                    self.guesses = self.guesses.saturating_mul(times);
                }
                _ => self.add(part),
            }
        }
    }

    fn add(&mut self, part: &Match) {
        if self.parts.iter().any(|(known, _)| *known == part.token) {
            return;
        }
        let kind = match &part.pattern {
            MatchPattern::Dictionary(found) if self.known.hold(&found.matched_word) => Kind::Known,
            MatchPattern::Dictionary(_) => Kind::Word,
            _ => Kind::Other,
        };
        self.parts.push((part.token.clone(), kind));
        let guesses = part.guesses.unwrap_or(u64::MAX);
        let guesses = match (kind, part.token.chars().count()) {
            (Kind::Known, _) | (_, 1) => GUESSES_FOR_ONE_CHARACTER,
            _ => guesses.max(LEAST_GUESSES_FOR_MORE),
        };
        // A mark stands anywhere: what it counts says where, too. Any other
        // part may stand before, between or after the others.
        let is_mark = |part: &str| !part.contains(char::is_alphanumeric);
        let places = if is_mark(&part.token) {
            1
        } else {
            self.parts.iter().filter(|(part, _)| !is_mark(part)).count()
        };
        let places = u64::try_from(places).unwrap_or(u64::MAX);
        self.guesses = self.guesses.saturating_mul(places).saturating_mul(guesses);
    }

    /// What the longest part is, or the first of them.
    fn longest(&self) -> Option<Kind> {
        let parts = self.parts.iter().rev();
        let first_longest = parts.max_by_key(|(part, _)| part.chars().count());
        first_longest.map(|(_, kind)| *kind)
    }
}

/// What to read of `text`, which zxcvbn takes for chance, by itself: the marks
/// at its ends and what stands between them, or else each of its [`rows`]. So
/// the `$ummer` of `[$ummer]` stays together.
fn pieces(text: &str) -> Vec<String> {
    let rows = rows(text);
    let is_mark = |row: &String| !row.contains(char::is_alphanumeric);
    match rows.as_slice() {
        [first, between @ .., last] if between.len() > 1 && is_mark(first) && is_mark(last) => {
            vec![first.clone(), between.concat(), last.clone()]
        }
        _ => rows,
    }
}

/// The letters, the digits and the same mark of `text`, in rows: `-`, `2026`,
/// `-` and `!!` of `-2026-!!`.
fn rows(text: &str) -> Vec<String> {
    let kind = |c: &char| (c.is_alphabetic(), c.is_numeric());
    let chars: Vec<char> = text.chars().collect();
    let rows = chars
        .chunk_by(|one, next| one == next || (one.is_alphanumeric() && kind(one) == kind(next)));
    rows.map(|row| row.iter().collect()).collect()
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
            // Neither capitals, nor marks, nor a few digits make it another.
            "30SecondsToMars!",
            "30-seconds-to-mars-2026",
            // Nor does the shift key, held for a part of it.
            "1qaz@WSX3edc$RFV",
            "!QAZ@WSX#EDC$RFV2026",
            "1qaz@WSX3edc$RFV!",
            // Nor digits before it.
            "2026: 30 seconds to mars",
            // This one is used most with these marks.
            "changed_due_to_fraud",
            "Changed-Due-To-Fraud1!",
            "!changedduetofraud",
            // Nor does typing it again.
            "30secondstomars30secondstomars",
            "30secondstomars 30secondstomars",
            "30secondstomars30secondstomars2026!",
            // A word that everybody knows, and what people add to it to
            // please a rule that asks for digits and marks.
            "Password2026!!!",
            "P@ssw0rd2026!!!",
            "Company@2026!!!",
            "P@$$w0rd@2026#1",
            "P@$$word!123456",
            "[$ummer]20262026",
            "manchester united",
            // As who has another keyboard types it.
            "Pässwörd2026!!!",
            // The same mark between all its letters, or digits.
            "1 2 3 4 5 6 7 8 9",
            "p-a-s-s-w-o-r-d-1",
            // Each of its letters twice, or with a digit after it.
            "ppaasssswwoorrdd",
            "p1a1s1s1w1o1r1d1",
            // Four easy parts: zxcvbn takes three of them for chance.
            "Password2026abcPassword",
            // The same, where those three are chance by themselves too.
            "P@ssw0rd-2026-!",
            "P@ssword-2026-1",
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
            "01/01/2000 01/01/2000",
            // The same mark between all its letters.
            "b.c.d.e.f.g.h.i.j.k",
            // Each letter several times in a row, or about as often.
            "aaaaabbbbbcccccddddd",
            "aabbccddeeffgghh",
            "aaa-bbbb-ccc-dd-e",
            // A digit after each letter.
            "1a2b3c4d5e6f7g8h",
            "abc123def456ghi789jkl012mno345",
            "a11b22c33d44e55f66g77h88i99j00k11",
            // Both.
            "aabb11ccdd22eeff33",
            // The same with the shift key held for the digits.
            "b!c@d#e$f%g^h&i*",
            "))((**&&^^%%$$##",
            // The same word several times, in any writing.
            "пароль пароль пароль",
            "パスワードパスワードパスワード",
            "비밀번호비밀번호비밀번호비밀번호",
            // Each row of keys twice, with the shift key held and without.
            "1qaz!QAZ2wsx@WSX",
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
            "l.o.v.e.l.a.c.e-1",
            // Backwards, and with look-alikes.
            "ecalevol.ada2026",
            "l0vel4ce-4d4-ex4mple-2026",
            // With something else that is easy.
            "Password2026AdaLovelace",
            "ada30secondstomars",
            // Each letter twice, or with a digit after it.
            "lloovveellaaccee",
            "l1o1v1e1l1a1c1e1",
            // The service, by its name and by where its web app is.
            "bento-bento-bento",
            "Acme-Widgets-2026!",
            "app.acme-widgets.io",
        ] {
            assert_eq!(weakness(easy, &known()), Some(Weakness::Known), "{easy}");
        }
        let hard = "ada correct horse battery";
        assert_eq!(weakness(hard, &known()), None, "the rest is hard enough");
    }

    /// Taking `ali` out of `California` leaves what nobody would guess, and
    /// so does `com` of an address out of `Communication`.
    #[test]
    fn a_short_name_inside_a_word_does_not_make_the_word_hard_to_guess() {
        let known = KnownWords::default().with(["ali.lindqvist@example.com", "Ali Lindqvist"]);

        for easy in [
            "California2026!",
            "CaliforniaLindqvist2026!",
            "CommunicationLindqvist1",
        ] {
            let weakness = weakness(easy, &known);

            assert_eq!(weakness, Some(Weakness::Common), "{easy}");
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
            // Letters and digits that take turns as chance has it, here
            // without a name that it happens to hold.
            "0708dd5dd3ad42d3",
            "мой дядя самых честных правил",
            "私の秘密の言葉はとても長いです",
            // Twice is no easier than once.
            "xk9 lovelace vq3 zw8 xk9 lovelace vq3 zw8",
        ] {
            assert_eq!(weakness(hard, &known()), None, "{hard}");
        }
    }

    #[test]
    fn what_repeats_is_found_however_often_it_does() {
        for (text, starts) in [
            ("abababab", &["ab", "abab", "abababab"] as &[&str]),
            ("aaa", &["a", "aaa"]),
            ("éàéà", &["éà", "éàéà"]),
            ("abcab", &["abcab"]),
            ("", &[""]),
        ] {
            assert_eq!(repeated(text), starts);
        }
    }

    #[test]
    fn what_only_makes_a_text_longer_is_left_out() {
        for (text, left) in [("aaabbc", Some("abc")), ("aabbc", None), ("", None)] {
            let squeezed = squeezed(text).map(|(once, _)| once);
            assert_eq!(squeezed.as_deref(), left, "squeezed: {text}");
        }
        for (text, left) in [
            ("a1b2", Some("ab")),
            ("12ab34cd", Some("abcd")),
            // The last turn may be cut short, and no other.
            ("a11b22c3", Some("abc")),
            ("abc123def456g", Some("abcdefg")),
            ("a11b2c33", None),
            ("a1b2c33", None),
            // Two turns are none.
            ("a1b", None),
            ("ab12cd3", None),
            ("summer2026", None),
        ] {
            let apart = apart(text, &known()).map(|(letters, _)| letters);
            assert_eq!(apart.as_deref(), left, "apart: {text}");
        }
    }

    #[test]
    fn what_stands_between_marks_is_read_as_one() {
        for (text, read) in [
            ("[$ummer]", &["[", "$ummer", "]"] as &[&str]),
            ("!!ab12-", &["!!", "ab12", "-"]),
            ("-ab-", &["-", "ab", "-"]),
            // These have a mark at one end, or at neither.
            ("-ab12cd", &["-", "ab", "12", "cd"]),
            ("ab12-cd", &["ab", "12", "-", "cd"]),
        ] {
            assert_eq!(pieces(text), read);
        }
    }

    #[test]
    fn each_digit_is_known_by_its_mark() {
        let digits: String = "!@#$%^&*()".chars().map(unshifted).collect();
        assert_eq!(digits, "1234567890");
    }

    #[test]
    fn the_list_holds_3_000_fingerprints() {
        let common: Vec<&str> = COMMON.lines().collect();
        let hex = |c: char| matches!(c, '0'..='9' | 'a'..='f');

        assert_eq!(common.len(), 3_000);
        assert!(common.is_sorted_by(|one, next| one < next), "in order");
        assert!(COMMON.ends_with('\n'), "the last is a line as well");
        assert!(
            common
                .iter()
                .all(|line| line.len() == 16 && line.chars().all(hex))
        );
    }

    /// Ten milliseconds on an ordinary processor, the most that #532 allows,
    /// and ten times that here: this build is not optimised, and other tests
    /// run beside it. The first three are the slowest that a search of two
    /// hours found. A name of a hundred words makes none of them slower.
    #[test]
    fn no_password_takes_long_to_judge() {
        let name: Vec<String> = ('一'..='龥').take(127).map(String::from).collect();
        let known = known().with([name.join(" ").as_str()]);
        for slow in [
            "(1a775$!@a1a7+56!4+1a7@5aa$91@ada1999|9b@5929+1@$@$@@9+1@$@@1@(+1+$",
            "9<!!6+($$aab(+a!6+($(|55!<$+@1!a+1(65696179||b+12.12.1999b.12.1999!",
            "0%abab798|50!5a1a77ada50a5a1aabab05065b1a[79805665b1{499805<|5b1449",
            &"4@8({[<369!1|70$5+%2abc".repeat(5),
            &"0123456789".repeat(12),
            &"a".repeat(128),
            &"ﷺ".repeat(128),
        ] {
            let quickest = (0..5).map(|_| {
                let start = Instant::now();
                weakness(slow, &known);
                start.elapsed()
            });
            let took = quickest.min().unwrap();
            assert!(took < Duration::from_millis(100), "{slow}: {took:?}");
        }
    }
}
