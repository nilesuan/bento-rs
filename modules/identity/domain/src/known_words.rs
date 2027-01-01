//! What is known of somebody, which counts for nothing in their password,
//! however they write it there (ADR 0229).

use std::{cmp::Reverse, iter, ops::RangeInclusive};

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
}

impl KnownWords {
    /// How much of a text counts. Nothing longer is an address or a name,
    /// and a request may bring anything for one.
    const MOST_CHARS: usize = 254;
    /// Anything shorter, such as `of`, says nothing about whose password it
    /// is. It is in bytes, since two characters make a whole name in Chinese.
    const LEAST_BYTES: usize = 3;

    /// These, and those of `texts`: each as a whole, by its words from the
    /// last to the first, on either side of an `@`, `/` or `:`, and word by
    /// word.
    #[must_use]
    pub fn with<'a>(&self, texts: impl IntoIterator<Item = &'a str>) -> Self {
        let mut known = self.words.clone();
        for text in texts {
            let text: String = folded(text).take(Self::MOST_CHARS).collect();
            let words = text.split(|c: char| !c.is_alphanumeric());
            let last_first: String = words.clone().rev().collect();
            let wholes = [text.as_str(), last_first.as_str()];
            let sides = text.split(['@', '/', ':']);
            for piece in wholes.into_iter().chain(sides).chain(words) {
                let word: Vec<char> = piece.chars().filter_map(letter).collect();
                let bytes: usize = word.iter().map(|c| c.len_utf8()).sum();
                if bytes >= Self::LEAST_BYTES {
                    known.push(word.iter().rev().copied().collect());
                    known.push(word);
                }
            }
        }
        known.sort_unstable_by(|one, other| {
            let longest_first = |word: &Vec<char>| Reverse(word.len());
            (longest_first(one), one).cmp(&(longest_first(other), other))
        });
        known.dedup();
        Self { words: known }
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
/// `munoz`, as the one is typed by who cannot type the other.
pub(crate) fn folded(text: &str) -> impl Iterator<Item = char> {
    text.nfkd()
        .filter(|c| !matches!(c, '\u{300}'..='\u{36f}'))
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

    #[test]
    fn a_text_of_any_length_is_read_so_far() {
        let known = |text: &str| KnownWords::default().with([text]).count();
        let words: String = (0..100_000).map(|n| format!("w{n} ")).collect();

        assert!(known(&words) < KnownWords::MOST_CHARS);
        // Each character makes eighteen.
        assert!(known(&"ﷺ ".repeat(100_000)) < KnownWords::MOST_CHARS);
    }
}
