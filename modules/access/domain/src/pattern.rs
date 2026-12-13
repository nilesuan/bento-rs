//! Patterns, as in IAM: `*` matches any run of characters (none included),
//! `?` any one character, and `${key}` is a policy variable, replaced by the
//! request's value for `key`. `${*}`, `${?}` and `${$}` stand for a literal
//! `*`, `?` and `$`.
//!
//! A variable's value always matches literally: a `*` inside it cannot turn
//! into a wildcard.

use std::iter;

use crate::Context;

/// What a pattern may contain. Where wildcards are off, `*` and `?` are
/// ordinary characters; where variables are off, so is `${`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Syntax {
    pub wildcards: bool,
    pub variables: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pattern {
    source: String,
    tokens: Vec<Token>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Char(char),
    AnyRun,
    AnyChar,
    Variable(String),
}

/// A pattern with its variables replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolved(Vec<Glob>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Glob {
    Char(char),
    AnyRun,
    AnyChar,
}

impl Pattern {
    pub(crate) fn parse(source: &str, syntax: Syntax) -> Result<Self, String> {
        let mut tokens = Vec::with_capacity(source.len());
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '*' if syntax.wildcards => tokens.push(Token::AnyRun),
                '?' if syntax.wildcards => tokens.push(Token::AnyChar),
                '$' if syntax.variables && chars.peek() == Some(&'{') => {
                    chars.next();
                    let mut name = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some(c) => name.push(c),
                            None => {
                                return Err(format!("{source:?} opens `${{` without closing it"));
                            }
                        }
                    }
                    tokens.push(match name.as_str() {
                        "*" => Token::Char('*'),
                        "?" => Token::Char('?'),
                        "$" => Token::Char('$'),
                        "" => return Err(format!("{source:?} has an empty variable `${{}}`")),
                        _ => Token::Variable(name),
                    });
                }
                c => tokens.push(Token::Char(c)),
            }
        }
        Ok(Self {
            source: source.to_owned(),
            tokens,
        })
    }

    /// The pattern as it was written.
    pub(crate) fn source(&self) -> &str {
        &self.source
    }

    /// The keys of the variables it uses.
    pub(crate) fn variables(&self) -> impl Iterator<Item = &str> {
        self.tokens.iter().filter_map(|token| match token {
            Token::Variable(key) => Some(key.as_str()),
            _ => None,
        })
    }

    /// Replaces the variables with the request's values. `None` when a
    /// variable has no single value in `context`.
    pub(crate) fn resolve(&self, context: &Context) -> Option<Resolved> {
        let mut globs = Vec::with_capacity(self.tokens.len());
        for token in &self.tokens {
            match token {
                Token::Char(c) => globs.push(Glob::Char(*c)),
                Token::AnyRun => globs.push(Glob::AnyRun),
                Token::AnyChar => globs.push(Glob::AnyChar),
                Token::Variable(key) => globs.extend(context.single(key)?.chars().map(Glob::Char)),
            }
        }
        Some(Resolved(globs))
    }

    /// Whether `text` matches, with the variables taken from `context`. A
    /// pattern with a variable that `context` cannot resolve matches nothing.
    pub(crate) fn matches(&self, text: &str, context: &Context, ignore_case: bool) -> bool {
        self.resolve(context)
            .is_some_and(|resolved| resolved.matches(text, ignore_case))
    }

    /// Whether some text that starts with `prefix` could match, whatever
    /// values the variables take: here a variable may stand for any text,
    /// as `*` does. Case counts.
    pub(crate) fn could_match_from(&self, prefix: &str) -> bool {
        self.after(prefix).is_some()
    }

    /// Like [`Self::could_match_from`], for text that goes on past `prefix`.
    pub(crate) fn could_match_past(&self, prefix: &str) -> bool {
        self.after(prefix)
            .is_some_and(|reached| reached.iter().take(self.tokens.len()).any(|&here| here))
    }

    /// Where the pattern may stand once it has matched `prefix`, as in a
    /// nondeterministic automaton: `reached[i]` when the tokens before `i`
    /// may have matched it all, and `reached[len]` at the pattern's end.
    /// `None` when no way through matches `prefix`.
    fn after(&self, prefix: &str) -> Option<Vec<bool>> {
        let start = iter::once(true).chain(iter::repeat_n(false, self.tokens.len()));
        let mut reached = self.skip_empty(start);
        for c in prefix.chars() {
            let next = self.skip_empty(self.step(&reached, c));
            if !next.contains(&true) {
                return None;
            }
            reached = next;
        }
        Some(reached)
    }

    /// Where the pattern may stand once the places it stood at, `reached`,
    /// take `c`: past a character or a `?` that matches it, or still at a
    /// `*` or a variable.
    fn step(&self, reached: &[bool], c: char) -> Vec<bool> {
        let mut next = Vec::with_capacity(reached.len());
        // Whether the token before the next place took `c` and moved past it.
        let mut moved = false;
        for (token, &here) in self.tokens.iter().zip(reached) {
            let (stays, moves) = match token {
                Token::Char(expected) => (false, here && *expected == c),
                Token::AnyChar => (false, here),
                Token::AnyRun | Token::Variable(_) => (here, false),
            };
            next.push(stays || moved);
            moved = moves;
        }
        next.push(moved);
        next
    }

    /// A `*` or a variable may match nothing: reaching one reaches the
    /// token after it too.
    fn skip_empty(&self, reached: impl IntoIterator<Item = bool>) -> Vec<bool> {
        let mut tokens = self.tokens.iter();
        let mut skipped = false;
        let mut closed = Vec::with_capacity(self.tokens.len() + 1);
        for here in reached {
            let token = tokens.next();
            let here = here || skipped;
            skipped = here && matches!(token, Some(Token::AnyRun | Token::Variable(_)));
            closed.push(here);
        }
        closed
    }
}

impl Resolved {
    pub(crate) fn matches(&self, text: &str, ignore_case: bool) -> bool {
        let text: Vec<char> = text.chars().collect();
        glob(&self.0, &text, ignore_case)
    }

    /// The text, for comparisons without wildcards.
    pub(crate) fn text(&self) -> String {
        self.0
            .iter()
            .map(|glob| match glob {
                Glob::Char(c) => *c,
                Glob::AnyRun => '*',
                Glob::AnyChar => '?',
            })
            .collect()
    }
}

/// Wildcard matching in linear space: on a mismatch, go back to the last
/// `*` and let it swallow one more character.
fn glob(pattern: &[Glob], text: &[char], ignore_case: bool) -> bool {
    let same = |a: char, b: char| {
        if ignore_case {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    };
    let (mut p, mut t) = (0, 0);
    // The pattern position after the last `*`, and how much text it has taken.
    let mut last_star: Option<(usize, usize)> = None;
    while let Some(&character) = text.get(t) {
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
    pattern.iter().skip(p).all(|glob| *glob == Glob::AnyRun)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: Syntax = Syntax {
        wildcards: true,
        variables: true,
    };

    fn matches(pattern: &str, text: &str) -> bool {
        Pattern::parse(pattern, FULL)
            .unwrap()
            .matches(text, &Context::new(), false)
    }

    #[test]
    fn wildcards_match_runs_and_single_characters() {
        for (pattern, text) in [
            ("*", ""),
            ("*", "urn:bento::orders:order/1"),
            ("urn:bento::orders:order/*", "urn:bento::orders:order/1"),
            ("urn:bento::orders:order/*", "urn:bento::orders:order/"),
            ("urn:bento::orders:*/1", "urn:bento::orders:order/1"),
            ("orders:Get*", "orders:GetOrder"),
            ("a?c", "abc"),
            ("*a*b*", "xxaxxbxx"),
            ("*.pdf", "report.final.pdf"),
        ] {
            assert!(matches(pattern, text), "{pattern} ~ {text}");
        }
        for (pattern, text) in [
            ("urn:bento::orders:order/*", "urn:bento::orders:orders/1"),
            ("urn:bento::orders:order/*", "orders:order/1"),
            ("orders:Get*", "orders:ListOrders"),
            ("a?c", "ac"),
            ("a?c", "abbc"),
            ("*.pdf", "report.pdf.exe"),
            ("", "x"),
        ] {
            assert!(!matches(pattern, text), "{pattern} !~ {text}");
        }
    }

    #[test]
    fn case_is_ignored_only_when_asked() {
        let pattern = Pattern::parse("orders:get*", FULL).unwrap();

        assert!(pattern.matches("orders:GetOrder", &Context::new(), true));
        assert!(!pattern.matches("orders:GetOrder", &Context::new(), false));
    }

    #[test]
    fn variables_take_the_request_value_literally() {
        let pattern = Pattern::parse("urn:bento::users:user/${principal:Id}", FULL).unwrap();
        let mut context = Context::new();

        assert!(
            !pattern.matches("urn:bento::users:user/42", &context, false),
            "unresolved"
        );
        context.set("principal:id", vec!["42".to_owned()]);
        assert!(pattern.matches("urn:bento::users:user/42", &context, false));
        assert!(!pattern.matches("urn:bento::users:user/43", &context, false));

        context.set("principal:Id", vec!["*".to_owned()]);
        assert!(
            !pattern.matches("urn:bento::users:user/42", &context, false),
            "a value is not a wildcard"
        );
        assert!(pattern.matches("urn:bento::users:user/*", &context, false));

        context.set("principal:Id", vec!["1".to_owned(), "2".to_owned()]);
        assert!(
            !pattern.matches("urn:bento::users:user/1", &context, false),
            "multivalued"
        );
    }

    #[test]
    fn escapes_and_disabled_syntax_are_literal() {
        assert!(matches("a${*}b", "a*b"));
        assert!(!matches("a${*}b", "axb"));
        assert!(matches("${$}{x}", "${x}"));

        let plain = Pattern::parse(
            "a*${x}",
            Syntax {
                wildcards: false,
                variables: false,
            },
        )
        .unwrap();
        assert_eq!(plain.variables().count(), 0);
        assert!(plain.matches("a*${x}", &Context::new(), false));
        assert!(!plain.matches("abc", &Context::new(), false));
    }

    #[test]
    fn a_pattern_could_match_text_that_starts_with_a_prefix() {
        let order = "urn:bento::orders:order/";
        for pattern in [
            "*",
            "urn:*",
            "urn:bento::orders:order/*",
            "urn:bento::orders:order/1",
            "urn:bento::ord*:order/1",
            "urn:bento::*/1",
            "urn:bento::orders:?rder/?",
            "urn:bento::orders:order/${principal:Id}",
            "urn:bento::${principal:Id}",
        ] {
            let pattern = Pattern::parse(pattern, FULL).unwrap();
            assert!(pattern.could_match_from(order), "{pattern:?}");
            assert!(pattern.could_match_past(order), "{pattern:?}");
        }

        let exact = Pattern::parse(order, FULL).unwrap();
        assert!(exact.could_match_from(order));
        assert!(!exact.could_match_past(order), "nothing comes after");

        for pattern in [
            "urn:bento::orders:ordr/*",
            "urn:bento::orders:?rdr/*",
            "urn:other::orders:order/*",
            "urn:bento::orders:order",
            "orders:order/*",
            "URN:bento::orders:order/*",
        ] {
            let pattern = Pattern::parse(pattern, FULL).unwrap();
            assert!(!pattern.could_match_from(order), "{pattern:?}");
            assert!(!pattern.could_match_past(order), "{pattern:?}");
        }
    }

    #[test]
    fn broken_variables_are_refused() {
        assert!(Pattern::parse("urn:bento::users:user/${principal:Id", FULL).is_err());
        assert!(Pattern::parse("urn:bento::users:user/${}", FULL).is_err());
    }

    mod properties {
        use std::time::{Duration, Instant};

        use proptest::prelude::*;

        use super::*;

        const PLAIN: Syntax = Syntax {
            wildcards: false,
            variables: false,
        };

        /// Text with what patterns are written with among any other
        /// characters.
        fn any_text() -> impl Strategy<Value = String> {
            let written_with = prop::sample::select(&['*', '?', '$', '{', '}', 'a', ':', '/'][..]);
            prop::collection::vec(prop_oneof![3 => written_with, 1 => any::<char>()], 0..24)
                .prop_map(String::from_iter)
        }

        /// Up to `max` characters out of `alphabet`, so that patterns and
        /// texts often match.
        fn characters(alphabet: &'static [char], max: usize) -> impl Strategy<Value = Vec<char>> {
            prop::collection::vec(prop::sample::select(alphabet), 0..=max)
        }

        fn small(alphabet: &'static [char], max: usize) -> impl Strategy<Value = String> {
            characters(alphabet, max).prop_map(String::from_iter)
        }

        /// `text` with each `*`, `?` and `$` written as `${*}`, `${?}` and
        /// `${$}`.
        fn escape(text: &str) -> String {
            text.chars()
                .map(|c| match c {
                    '*' | '?' | '$' => format!("${{{c}}}"),
                    c => c.to_string(),
                })
                .collect()
        }

        /// Whether `pattern` matches the whole of `text`, read as the module
        /// says: `*` matches any run of characters, none included, `?` any
        /// one character, and any other character itself.
        fn reference(pattern: &[char], text: &[char]) -> bool {
            match (pattern.split_first(), text.split_first()) {
                (None, _) => text.is_empty(),
                (Some(('*', rest)), _) => {
                    reference(rest, text)
                        || text
                            .split_first()
                            .is_some_and(|(_, after)| reference(pattern, after))
                }
                (Some(_), None) => false,
                (Some(('?', rest)), Some((_, after))) => reference(rest, after),
                (Some((expected, rest)), Some((found, after))) => {
                    expected == found && reference(rest, after)
                }
            }
        }

        /// Whether some text that starts with `prefix` matches `pattern`:
        /// whether the pattern, up to some point, matches all of `prefix`.
        fn reference_from(pattern: &[char], prefix: &[char]) -> bool {
            (0..=pattern.len())
                .filter_map(|end| pattern.get(..end))
                .any(|start| reference(start, prefix))
        }

        proptest! {
            #[test]
            fn any_text_parses_as_written_and_only_a_variable_is_refused(
                source in any_text(),
                wildcards in any::<bool>(),
                variables in any::<bool>(),
            ) {
                match Pattern::parse(&source, Syntax { wildcards, variables }) {
                    Ok(pattern) => prop_assert_eq!(pattern.source(), source.as_str()),
                    Err(_) => prop_assert!(variables),
                }
            }

            #[test]
            fn without_wildcards_or_variables_a_pattern_matches_only_itself(
                source in any_text(),
                other in any_text(),
            ) {
                let pattern = Pattern::parse(&source, PLAIN).unwrap();
                let context = Context::new();

                prop_assert!(pattern.matches(&source, &context, false));
                prop_assert_eq!(pattern.matches(&other, &context, false), other == source);
            }

            #[test]
            fn escaped_text_matches_only_itself(text in any_text(), other in any_text()) {
                let pattern = Pattern::parse(&escape(&text), FULL).unwrap();
                let context = Context::new();

                prop_assert!(pattern.matches(&text, &context, false));
                prop_assert_eq!(pattern.matches(&other, &context, false), other == text);
            }

            #[test]
            fn a_variable_matches_its_value_literally(value in any_text(), other in any_text()) {
                let pattern = Pattern::parse("${test:Key}", FULL).unwrap();
                let mut context = Context::new();
                context.set("test:Key", vec![value.clone()]);

                prop_assert!(pattern.matches(&value, &context, false));
                prop_assert_eq!(pattern.matches(&other, &context, false), other == value);
            }

            #[test]
            fn a_variable_without_exactly_one_value_matches_nothing(
                values in prop::option::of(prop_oneof![
                    Just(Vec::new()),
                    prop::collection::vec(any_text(), 2..4),
                ]),
                other in any_text(),
            ) {
                let pattern = Pattern::parse("${test:Key}", FULL).unwrap();
                let mut context = Context::new();
                let texts: Vec<String> = values.iter().flatten().cloned().chain([other]).collect();
                if let Some(values) = values {
                    context.set("test:Key", values);
                }

                for text in texts {
                    prop_assert!(!pattern.matches(&text, &context, false), "{:?}", text);
                }
            }

            #[test]
            fn wildcards_match_as_the_module_says_and_ignore_case_when_asked(
                pattern in small(&['a', 'b', 'A', '*', '?'], 8),
                text in small(&['a', 'b', 'A'], 10),
                ignore_case in any::<bool>(),
            ) {
                let read = |text: &str| -> Vec<char> {
                    if ignore_case {
                        text.to_ascii_lowercase().chars().collect()
                    } else {
                        text.chars().collect()
                    }
                };
                let parsed = Pattern::parse(&pattern, FULL).unwrap();

                prop_assert_eq!(
                    parsed.matches(&text, &Context::new(), ignore_case),
                    reference(&read(&pattern), &read(&text))
                );
            }

            /// `V` stands for a variable, which may stand for any text here,
            /// as `*` does.
            #[test]
            fn a_pattern_could_match_from_or_past_a_prefix_as_the_module_says(
                tokens in characters(&['a', 'b', '*', '?', 'V'], 6),
                prefix in characters(&['a', 'b'], 7),
            ) {
                let source: String = tokens
                    .iter()
                    .map(|token| match token {
                        'V' => "${test:Key}".to_owned(),
                        token => token.to_string(),
                    })
                    .collect();
                let as_stars: Vec<char> = tokens
                    .iter()
                    .map(|token| if *token == 'V' { '*' } else { *token })
                    .collect();
                let pattern = Pattern::parse(&source, FULL).unwrap();
                let text = String::from_iter(&prefix);
                let from = reference_from(&as_stars, &prefix);
                // `c` is a character that the pattern does not name.
                let past = ['a', 'b', 'c'].into_iter().any(|next| {
                    let mut longer = prefix.clone();
                    longer.push(next);
                    reference_from(&as_stars, &longer)
                });

                prop_assert_eq!(pattern.could_match_from(&text), from);
                prop_assert_eq!(pattern.could_match_past(&text), past);
            }

            /// `*a*aa…*b` against a long run of `a`: a matcher that went
            /// back to every `*` would take exponential time, where this one
            /// takes about a millisecond. The bound is a thousand times
            /// that, so that only such a matcher fails it.
            #[test]
            fn matching_stays_fast_however_many_wildcards(
                runs in prop::collection::vec(1..=12_usize, 1..=8),
                length in prop_oneof![0..=100_usize, 200..=1_000_usize],
                last in prop::sample::select(&['a', 'b'][..]),
            ) {
                let mut source: String =
                    runs.iter().map(|run| format!("*{}", "a".repeat(*run))).collect();
                source.push_str("*b");
                let text = format!("{}{last}", "a".repeat(length));
                let pattern = Pattern::parse(&source, FULL).unwrap();
                let needed: usize = runs.iter().sum();

                let start = Instant::now();
                let matched = pattern.matches(&text, &Context::new(), false);
                let could_match_from = pattern.could_match_from(&text);
                let could_match_past = pattern.could_match_past(&text);
                let took = start.elapsed();

                prop_assert_eq!(matched, last == 'b' && length >= needed);
                // The pattern starts with `*`: some longer text that starts
                // with any text matches.
                prop_assert!(could_match_from && could_match_past);
                prop_assert!(took < Duration::from_secs(1), "took {:?}", took);
            }
        }
    }
}
