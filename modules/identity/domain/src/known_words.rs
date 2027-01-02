//! What is known of somebody, which counts for nothing in their password,
//! however they write it there (ADR 0229).

use std::{iter, ops::RangeInclusive};

use unicode_normalization::UnicodeNormalization;

/// What somebody who aims at one person tries first: their address, their
/// name, and what the service is called.
///
/// Not `Debug`: they say who somebody is.
#[derive(Clone, Default)]
pub struct KnownWords {
    /// Each forwards and backwards, the longest first, as the letters that
    /// [`letter`] makes of it.
    words: Vec<Vec<char>>,
    /// Each as it is, for zxcvbn, the longest first.
    plain: Vec<String>,
}

impl KnownWords {
    /// How much of a text counts. Nothing longer is an address or a name,
    /// and a request may bring anything for one.
    const MOST_CHARS: usize = 254;
    /// Anything shorter, such as `of`, says nothing about whose password it
    /// is. It is in bytes, since two characters make a whole name in Chinese.
    const LEAST_BYTES: usize = 3;
    /// How many words count, the longest of them: an address, a name and what
    /// a service is called have a third of that. Judging a password takes
    /// longer with each, and a request may bring a hundred for a name.
    const MOST_WORDS: usize = 100;

    /// These, and those of `texts`: each as a whole, by its words from the
    /// last to the first, on either side of an `@`, `/` or `:`, word by word,
    /// and by the letters of a word that has digits, as `ada` of `ada90`.
    #[must_use]
    pub fn with<'a>(&self, texts: impl IntoIterator<Item = &'a str>) -> Self {
        let mut known = self.clone();
        for text in texts {
            let text: String = text.chars().take(Self::MOST_CHARS).collect();
            let plain: String = folded(&text).take(Self::MOST_CHARS).collect();
            known.add(&folded(&written_out(&text)).collect::<String>());
            // And as `Mueller` types it with the key for an `ü`.
            let pairs = ["ae", "oe", "ue", "aa"];
            known.add(&pairs.iter().fold(plain.clone(), |text, pair| {
                text.replace(pair, pair.split_at(1).0)
            }));
            known.add(&plain);
        }
        known.words = longest(known.words, Vec::len);
        known.plain = longest(known.plain, String::len);
        known
    }

    fn add(&mut self, text: &str) {
        let words = text.split(|c: char| !c.is_alphanumeric());
        let last_first: String = words.clone().rev().collect();
        let wholes = [text, last_first.as_str()];
        let sides = text.split(['@', '/', ':']);
        let without_digits = text.split(|c: char| !c.is_alphabetic());
        for piece in wholes
            .into_iter()
            .chain(sides)
            .chain(words)
            .chain(without_digits)
        {
            let plain: String = piece.chars().filter(|c| c.is_alphanumeric()).collect();
            if plain.len() >= Self::LEAST_BYTES {
                self.plain.push(plain);
            }
            let word: Vec<char> = piece.chars().filter_map(letter).collect();
            let bytes: usize = word.iter().map(|c| c.len_utf8()).sum();
            if bytes >= Self::LEAST_BYTES {
                self.words.push(word.iter().rev().copied().collect());
                self.words.push(word);
            }
        }
    }

    /// Each of them, for zxcvbn to find in a text beside its own words.
    pub(crate) fn plain(&self) -> Vec<&str> {
        self.plain.iter().map(String::as_str).collect()
    }

    /// Whether `word`, which zxcvbn found, is one of them.
    pub(crate) fn hold(&self, word: &str) -> bool {
        self.plain.iter().any(|known| known == word)
    }

    /// `text` without the words that it holds, the longest first, nor the
    /// marks inside them: `a.d.a` holds `ada`.
    pub(crate) fn taken_out_of(&self, text: &str) -> String {
        let letters = iter::zip(0.., text.chars().map(letter));
        let mut left: Vec<(usize, char)> = letters
            .filter_map(|(place, letter)| Some((place, letter?)))
            .collect();
        let mut taken: Vec<RangeInclusive<usize>> = Vec::new();
        for word in &self.words {
            let is_word = |here: &[(usize, char)]| {
                iter::zip(here, word).all(|((_, letter), other)| alike(*letter, *other))
            };
            while let Some(start) = left.windows(word.len()).position(is_word) {
                let out = left.drain(start..start + word.len());
                let places: Vec<usize> = out.map(|(place, _)| place).collect();
                if let (Some(first), Some(last)) = (places.first(), places.last()) {
                    taken.push(*first..=*last);
                }
            }
        }
        iter::zip(0.., text.chars())
            .filter(|(place, _)| !taken.iter().any(|places| places.contains(place)))
            .map(|(_, c)| c)
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> usize {
        self.words.len()
    }
}

/// As many of `words` as count, each once, the longest first.
fn longest<T: Ord>(mut words: Vec<T>, length: fn(&T) -> usize) -> Vec<T> {
    words.sort_unstable_by(|one, other| (length(other), one).cmp(&(length(one), other)));
    words.dedup();
    words.truncate(KnownWords::MOST_WORDS);
    words
}

/// The letter that `c` is or stands for, as the `4` and the `@` in `4d@` do,
/// or `None` for another mark. It knows the look-alikes that zxcvbn knows,
/// and takes an `l` for an `i`, since a `1` may stand for both. A `7` stays
/// what it is: [`alike`] knows which letters it stands for.
fn letter(c: char) -> Option<char> {
    let letter = match c {
        '4' | '@' => 'a',
        '8' => 'b',
        '(' | '{' | '[' | '<' => 'c',
        '3' => 'e',
        '6' | '9' => 'g',
        '1' | '!' | '|' | 'l' => 'i',
        '0' => 'o',
        '5' | '$' => 's',
        '+' => 't',
        '%' => 'x',
        '2' => 'z',
        _ => c,
    };
    letter.is_alphanumeric().then_some(letter)
}

/// Whether two letters that [`letter`] made are the same. A `7` may stand for
/// a `t`, and for an `l`, which is an `i` here.
fn alike(one: char, other: char) -> bool {
    one == other || matches!((one, other), ('7', 't' | 'i') | ('t' | 'i', '7'))
}

/// `text` in lowercase, and without accents: `Muñoz` and `ＭＵＮＯＺ` are both
/// `munoz`, as the one is typed by who cannot type the other. What is no
/// accent, such as the parts of a syllable in Korean, stays together.
pub(crate) fn folded(text: &str) -> impl Iterator<Item = char> {
    text.nfkd()
        .filter(|c| !matches!(c, '\u{300}'..='\u{36f}'))
        .nfc()
        .flat_map(char::to_lowercase)
        .flat_map(|c| {
            // These are letters of their own, so nothing takes them apart.
            let (one, two) = match c {
                'æ' => ('a', Some('e')),
                'đ' | 'ð' => ('d', None),
                'ħ' => ('h', None),
                'ı' => ('i', None),
                'ł' => ('l', None),
                'ø' => ('o', None),
                'œ' => ('o', Some('e')),
                'ß' => ('s', Some('s')),
                'ŧ' => ('t', None),
                'þ' => ('t', Some('h')),
                _ => (c, None),
            };
            iter::once(one).chain(two)
        })
}

/// `text` with the letters that have a dot, a ring or a stroke written out,
/// as people do without a key for them: `Jürgen` is `juergen`.
fn written_out(text: &str) -> String {
    let mut out = String::new();
    for c in text.nfc().flat_map(char::to_lowercase) {
        match c {
            'ä' => out.push_str("ae"),
            'ö' | 'ø' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'å' => out.push_str("aa"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rest(known: &str, text: &str) -> String {
        let text: String = folded(text).collect();
        KnownWords::default().with([known]).taken_out_of(&text)
    }

    #[test]
    fn a_word_is_taken_out_however_it_is_written() {
        for (known, text, left) in [
            ("Ada Lovelace", "AdaLovelace1815", "1815"),
            ("Ada Lovelace", "lovelace.ada", ""),
            ("Ada Lovelace", "x ecalevol y", "x  y"),
            ("Ada Lovelace", "L0VEL4CE!", "!"),
            ("Ada Lovelace", "-l.o.v.e.l.a.c.e-", "--"),
            ("Ada Lovelace", "7ovelace", ""),
            ("Bo Lindqvist", "7indqvis7.1990", ".1990"),
            ("agent7@example.com", "agent7 agentt", " "),
            ("ada@example.com", "ada@example.com", ""),
            ("ada@example.com", "my example", "my "),
            ("https://app.acme-widgets.io", "app.acme-widgets.io", ""),
            ("https://app.acme-widgets.io", "AcmeWidgets", ""),
            // As who has no such key types it, or as another key does.
            ("Ángel Muñoz", "angel munoz", ""),
            ("Søren Łukasz Strauß", "sorenlukaszstrauss", ""),
            // Or writes it out.
            ("Jürgen Weißgärtner", "weissgaertner.juergen", ""),
            ("Ju\u{308}rgen", "juergen", ""),
            ("Søren Ångström", "soeren aangstroem", ""),
            // Or has the key, and writes it out elsewhere.
            ("Juergen Mueller", "JürgenMüller1990", "1990"),
            ("Soeren Aangstroem", "SörenÅngström", ""),
            ("김민준", "김민준1990", "1990"),
            // What people put after a name that somebody else has.
            ("ada.lovelace90@example.com", "lovelace1815", "1815"),
            ("4da5lovelace", "lovelace", ""),
            ("Ada", "ＡＤＡ", ""),
            // Short names count together, in either order, or by themselves
            // where that is a whole name.
            ("Bo Li", "BoLi1990", "1990"),
            ("Bo Li", "li-bo-1990", "-1990"),
            ("李娜", "李娜1990", "1990"),
        ] {
            assert_eq!(rest(known, text), left, "{known}: {text}");
        }
    }

    /// So that a name cannot make a password take long to judge.
    #[test]
    fn of_very_many_words_the_longest_count() {
        let many: Vec<String> = ('一'..='龥').take(127).map(String::from).collect();
        let known = KnownWords::default().with([many.join(" ").as_str(), "lovelace"]);

        assert_eq!(known.words.len(), KnownWords::MOST_WORDS);
        assert_eq!(known.plain().len(), KnownWords::MOST_WORDS);
        assert_eq!(known.taken_out_of("lovelace"), "");
    }

    #[test]
    fn what_is_no_word_stays() {
        for (known, text) in [
            ("Ada Lovelace", "correct horse battery"),
            ("Bo Li", "a bold limit"),
            ("", "a.b"),
            ("@", "a@b"),
            ("-", "a-b"),
        ] {
            assert_eq!(rest(known, text), text, "{known}");
        }
    }

    #[test]
    fn the_longest_goes_first_and_each_as_often_as_it_is_there() {
        let known = KnownWords::default().with(["ann", "annabel"]);

        assert_eq!(known.taken_out_of("annabel ann annabel"), "  ");
        assert_eq!(known.with(["ann"]).count(), known.count(), "each once");
    }

    /// Every one that zxcvbn knows.
    #[test]
    fn a_word_is_taken_out_with_any_look_alike() {
        for (known, text) in [
            ("aabccccegg", "4@8({[<369"),
            ("iiillostt", "1!|1|05+7"),
            ("iiisxzil", "1!|$%27l"),
        ] {
            assert_eq!(rest(known, text), "", "{known}");
        }
    }

    #[test]
    fn a_text_of_any_length_is_read_so_far() {
        let known = |text: &str| KnownWords::default().with([text]).count();
        let words: String = (0..100_000).map(|n| format!("w{n} ")).collect();

        assert!(known(&words) < KnownWords::MOST_CHARS);
        // Each character makes eighteen.
        assert!(known(&"ﷺ ".repeat(100_000)) < KnownWords::MOST_CHARS);
    }
}
