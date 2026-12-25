//! A policy's resource and action patterns, and the requests they match.
//!
//! Evaluation, through the public API, must agree with a plain reading of
//! the rules that `pattern.rs` documents: `*` matches any run of characters,
//! `?` any one, `${key}` the request's value for the key, literally, and
//! `${*}`, `${?}` and `${$}` a literal `*`, `?` and `$`. Where the request has
//! no value for a variable, an `Allow` that uses it does not apply, and in a
//! `Deny` the pattern matches nothing. Actions ignore ASCII case; resources
//! do not.
#![no_main]

use std::iter;

use access_domain::{Context, PRINCIPAL_ID, Policy, PolicyDocument, PolicyName, Verdict, evaluate};
use kernel::Timestamp;
use libfuzzer_sys::{
    arbitrary::{Result, Unstructured},
    fuzz_target,
};
use serde_json::{Value, json};

fuzz_target!(|data: &[u8]| {
    let _ = check(&mut Unstructured::new(data));
});

fn check(u: &mut Unstructured<'_>) -> Result<()> {
    let principal: Option<String> = u.arbitrary()?;
    let mut context = Context::new();
    if let Some(id) = &principal {
        context.set(PRINCIPAL_ID, vec![id.clone()]);
    }

    // A resource pattern, and a resource made of the same pieces, so that
    // the two often match.
    let (pattern, resource) = pieces(u, principal.as_deref(), true)?;
    let (pattern, resource) = (format!("urn:{pattern}"), format!("urn:{resource}"));
    let not = u.arbitrary()?;
    let effect = *u.choose(&["Allow", "Deny"])?;
    let mut statement = json!({ "Effect": effect, "Action": "*" });
    statement[if not { "NotResource" } else { "Resource" }] = Value::from(pattern.as_str());
    if let Some(applied) = applied(statement, "fuzz:Read", &resource, &context)
        && let Some(resolved) = resolve(&pattern, true, principal.as_deref())
        && let Some(expected) = match resolved {
            Resolved::Missing => Some(effect == "Deny" && not),
            Resolved::Globs(globs) => applies(&globs, &resource, false, not),
        }
    {
        assert_eq!(
            applied, expected,
            "{effect} {pattern:?} (not: {not}) on {resource:?}, principal:Id {principal:?}"
        );
    }

    // An action pattern, and an action made of the same pieces.
    let (pattern, action) = pieces(u, None, false)?;
    let (pattern, action) = (format!("fuzz:{pattern}"), format!("fuzz:{action}"));
    let not = u.arbitrary()?;
    let mut statement = json!({ "Effect": "Allow", "Resource": "*" });
    statement[if not { "NotAction" } else { "Action" }] = Value::from(pattern.as_str());
    if let Some(applied) = applied(statement, &action, "urn:fuzz", &context)
        && let Some(Resolved::Globs(globs)) = resolve(&pattern, false, None)
        && let Some(expected) = applies(&globs, &action, true, not)
    {
        assert_eq!(applied, expected, "{pattern:?} (not: {not}) on {action:?}");
    }
    Ok(())
}

/// Whether this statement, the only one of a policy, applies to `action` on
/// `resource`. `None` if the statement is not valid.
fn applied(statement: Value, action: &str, resource: &str, context: &Context) -> Option<bool> {
    let document = PolicyDocument::from_value(&json!({ "Statement": statement })).ok()?;
    let name = PolicyName::parse("FuzzPolicy").expect("a valid name");
    let policy = Policy::create(name, "", document, Timestamp::UNIX_EPOCH).expect("a valid policy");
    let verdict = evaluate([&policy], action, resource, context);
    Some(verdict != Verdict::NotAllowed)
}

/// A pattern, and text made of the same pieces: literal text, the same or
/// in another case; what a `*` or a `?` stands for; a variable's value; an
/// escaped character. Some pieces go in one alone, so they may not match.
fn pieces(
    u: &mut Unstructured<'_>,
    principal: Option<&str>,
    variables: bool,
) -> Result<(String, String)> {
    let (mut pattern, mut text) = (String::new(), String::new());
    for _ in 0..u.int_in_range(0..=8)? {
        match u.int_in_range(0..=7)? {
            0 => {
                let literal = chunk(u, variables)?;
                pattern.push_str(&literal);
                text.push_str(&recased(u, &literal)?);
            }
            1 => {
                pattern.push('*');
                text.push_str(&chunk(u, variables)?);
            }
            2 => {
                pattern.push('?');
                text.push(u.arbitrary()?);
            }
            3 if variables => {
                pattern.push_str(&format!("${{{}}}", recased(u, PRINCIPAL_ID)?));
                text.push_str(principal.unwrap_or_default());
            }
            4 if variables => {
                let (escape, literal) =
                    *u.choose(&[("${*}", '*'), ("${?}", '?'), ("${$}", '$')])?;
                pattern.push_str(escape);
                text.push(literal);
            }
            5 if variables => pattern.push_str(&format!("${{{}}}", chunk(u, true)?)),
            6 => pattern.push_str(&chunk(u, variables)?),
            _ => text.push_str(&chunk(u, variables)?),
        }
    }
    Ok((pattern, text))
}

/// Some text: any, or letters and digits alone, which is all an action's
/// operation may hold besides wildcards.
fn chunk(u: &mut Unstructured<'_>, any: bool) -> Result<String> {
    let text: &str = u.arbitrary()?;
    Ok(if any {
        text.to_owned()
    } else {
        text.chars().filter(char::is_ascii_alphanumeric).collect()
    })
}

/// `text`, with the ASCII case of some of its letters changed.
fn recased(u: &mut Unstructured<'_>, text: &str) -> Result<String> {
    let mut flips: u64 = u.arbitrary()?;
    Ok(text
        .chars()
        .map(|c| {
            let flip = flips & 1 == 1;
            flips >>= 1;
            match c {
                _ if !flip => c,
                c if c.is_ascii_lowercase() => c.to_ascii_uppercase(),
                c => c.to_ascii_lowercase(),
            }
        })
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Glob {
    Char(char),
    AnyRun,
    AnyChar,
}

/// What a pattern stands for in a request.
enum Resolved {
    /// Its globs, each variable replaced by its value, letter by letter.
    Globs(Vec<Glob>),
    /// A variable has no value, so the pattern matches nothing.
    Missing,
}

/// The pattern in the request of `principal`: `None` if it cannot be read,
/// with a `${` left open, which the document refuses.
fn resolve(pattern: &str, variables: bool, principal: Option<&str>) -> Option<Resolved> {
    let mut globs = Vec::new();
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        if variables && rest.starts_with("${") {
            let close = rest.find('}')?;
            match &rest[2..close] {
                "*" => globs.push(Glob::Char('*')),
                "?" => globs.push(Glob::Char('?')),
                "$" => globs.push(Glob::Char('$')),
                key if key.eq_ignore_ascii_case(PRINCIPAL_ID) => match principal {
                    Some(value) => globs.extend(value.chars().map(Glob::Char)),
                    None => return Some(Resolved::Missing),
                },
                _ => return Some(Resolved::Missing),
            }
            rest = &rest[close + 1..];
        } else {
            globs.push(match c {
                '*' => Glob::AnyRun,
                '?' => Glob::AnyChar,
                c => Glob::Char(c),
            });
            rest = &rest[c.len_utf8()..];
        }
    }
    Some(Resolved::Globs(globs))
}

/// Whether a statement whose pattern is `globs` applies to `text`: `None`
/// when the pattern and the text are too long to check quickly.
fn applies(globs: &[Glob], text: &str, ignore_case: bool, not: bool) -> Option<bool> {
    if globs.len().saturating_mul(text.len()) > 1 << 20 {
        return None;
    }
    Some(matches(globs, text, ignore_case) != not)
}

/// Whether `globs` match all of `text`: `reached[i]` says whether the globs
/// so far match its first `i` characters.
fn matches(globs: &[Glob], text: &str, ignore_case: bool) -> bool {
    let text: Vec<char> = text.chars().collect();
    let same = |a: char, b: char| {
        if ignore_case {
            a.eq_ignore_ascii_case(&b)
        } else {
            a == b
        }
    };
    let mut reached = vec![false; text.len() + 1];
    reached[0] = true;
    for glob in globs {
        let before = &reached[..text.len()];
        reached = match *glob {
            Glob::AnyRun => reached
                .iter()
                .scan(false, |any, &here| {
                    *any |= here;
                    Some(*any)
                })
                .collect(),
            Glob::AnyChar => iter::once(false).chain(before.iter().copied()).collect(),
            Glob::Char(expected) => iter::once(false)
                .chain(
                    before
                        .iter()
                        .zip(&text)
                        .map(|(&here, &c)| here && same(expected, c)),
                )
                .collect(),
        };
    }
    reached[text.len()]
}
