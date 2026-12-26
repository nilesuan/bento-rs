//! What the tests of the server's own pages read them with: GraphiQL's, and
//! the one where a person lets an app into their account.

use std::collections::{BTreeMap, BTreeSet};

use axum::http::{HeaderMap, header};
use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

/// The start tags `<name …>` in `page`, each up to its `>`.
pub fn tags<'a>(page: &'a str, name: &str) -> Vec<&'a str> {
    page.match_indices(&format!("<{name}"))
        .map(|(at, _)| {
            let tag = &page[at..];
            &tag[..=tag.find('>').expect("a tag ends")]
        })
        .filter(|tag| tag[name.len() + 1..].starts_with(|c: char| c.is_whitespace() || c == '>'))
        .collect()
}

/// The value of the attribute `name` in `tag`, which the page writes
/// `name="value"`, without spaces in the value.
pub fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    tag.split_whitespace().find_map(|part| {
        part.strip_prefix(name)?
            .strip_prefix("=\"")?
            .split('"')
            .next()
    })
}

/// The hash of the text of each `<name>`, without attributes, in `page`, as a
/// policy allows it: `'sha256-…'`.
pub fn hashes(page: &str, name: &str) -> BTreeSet<String> {
    page.split(&format!("<{name}>"))
        .skip(1)
        .map(|text| {
            let (text, _) = text
                .split_once(&format!("</{name}>"))
                .expect("an element ends");
            let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
            format!("'sha256-{}'", STANDARD.encode(digest))
        })
        .collect()
}

/// The policy in `headers`, as each directive's sources, by its name.
pub fn policy(headers: &HeaderMap) -> BTreeMap<&str, BTreeSet<&str>> {
    let policy = headers[header::CONTENT_SECURITY_POLICY]
        .to_str()
        .expect("a policy in ASCII");
    policy
        .split(';')
        .map(|directive| {
            let mut words = directive.split_whitespace();
            let name = words.next().expect("a directive has a name");
            (name, words.collect())
        })
        .collect()
}
