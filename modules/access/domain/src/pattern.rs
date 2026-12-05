//! Patterns, as in IAM: `*` matches any run of characters (none included),
//! `?` any one character, and `${key}` is a policy variable, replaced by the
//! request's value for `key`. `${*}`, `${?}` and `${$}` stand for a literal
//! `*`, `?` and `$`.
//!
//! A variable's value always matches literally: a `*` inside it cannot turn
//! into a wildcard.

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

    /// At install time the value of each request variable is unknown. Treat it
    /// as an arbitrary string. In prefix mode, any suffix after the known
    /// resource prefix can satisfy the remaining tokens.
    pub(crate) fn could_match(&self, text: &str, prefix: bool) -> bool {
        let pattern: Vec<_> = self
            .tokens
            .iter()
            .map(|token| match token {
                Token::Char(c) => Glob::Char(*c),
                Token::AnyChar => Glob::AnyChar,
                Token::AnyRun | Token::Variable(_) => Glob::AnyRun,
            })
            .collect();
        glob(&pattern, &text.chars().collect::<Vec<_>>(), false, prefix)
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
}

impl Resolved {
    pub(crate) fn matches(&self, text: &str, ignore_case: bool) -> bool {
        let text: Vec<char> = text.chars().collect();
        glob(&self.0, &text, ignore_case, false)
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
fn glob(pattern: &[Glob], text: &[char], ignore_case: bool, prefix: bool) -> bool {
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
    while t < text.len() {
        match pattern.get(p) {
            Some(Glob::AnyRun) => {
                last_star = Some((p + 1, t));
                p += 1;
            }
            Some(Glob::AnyChar) => {
                p += 1;
                t += 1;
            }
            Some(Glob::Char(c)) if same(*c, text[t]) => {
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
    prefix || pattern[p..].iter().all(|glob| *glob == Glob::AnyRun)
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
            ("*", "orders:order/1"),
            ("orders:order/*", "orders:order/1"),
            ("orders:order/*", "orders:order/"),
            ("orders:*/1", "orders:order/1"),
            ("orders:Get*", "orders:GetOrder"),
            ("a?c", "abc"),
            ("*a*b*", "xxaxxbxx"),
            ("*.pdf", "report.final.pdf"),
        ] {
            assert!(matches(pattern, text), "{pattern} ~ {text}");
        }
        for (pattern, text) in [
            ("orders:order/*", "orders:orders/1"),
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
        let pattern = Pattern::parse("users:user/${principal:Id}", FULL).unwrap();
        let mut context = Context::new();

        assert!(
            !pattern.matches("users:user/42", &context, false),
            "unresolved"
        );
        context.set("principal:id", vec!["42".to_owned()]);
        assert!(pattern.matches("users:user/42", &context, false));
        assert!(!pattern.matches("users:user/43", &context, false));

        context.set("principal:Id", vec!["*".to_owned()]);
        assert!(
            !pattern.matches("users:user/42", &context, false),
            "a value is not a wildcard"
        );
        assert!(pattern.matches("users:user/*", &context, false));

        context.set("principal:Id", vec!["1".to_owned(), "2".to_owned()]);
        assert!(
            !pattern.matches("users:user/1", &context, false),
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
    fn broken_variables_are_refused() {
        assert!(Pattern::parse("users:user/${principal:Id", FULL).is_err());
        assert!(Pattern::parse("users:user/${}", FULL).is_err());
    }
}
