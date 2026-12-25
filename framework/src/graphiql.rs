//! GraphiQL, the GraphQL IDE that runs in a browser, which `GET /graphql`
//! serves only with `APP_GRAPHIQL=true` (ADR 0076).
//!
//! The page is the repository's own, `graphiql.html`, a fixed string. It
//! loads React 18.3.1, ReactDOM 18.3.1 and GraphiQL 4.1.2 from unpkg.com by
//! exact version, each with the `integrity` hash of the file that the
//! version's npm package holds, which unpkg serves byte for byte: a browser
//! runs those bytes or nothing. Each hash was made from the package's
//! tarball, checked first against the `dist.integrity` that the npm registry
//! publishes for it, with `openssl dgst -sha384 -binary <file> | openssl
//! base64 -A`. No later release has these files: 4.1.2 is the last
//! GraphiQL 4, and 18.3.1 the last React 18, and later ones publish no
//! build for a page to load as a script.
//!
//! GraphiQL reads the schema by introspection, with graphql-js's query,
//! which nests 15 fields deep: deeper than the 10 that `build_schema` lets
//! any operation go. So the page's own script gives GraphiQL a fetcher that
//! sends, in place of that query, a copy of it whose fragment `TypeRef`
//! reads `ofType` 4 times rather than 9: 10 fields deep, and enough to read
//! every type reference of the schema whole, as `tests/api/graphiql.rs`
//! checks. The depth limit stays as it is, for every operation.
//!
//! [`POLICY`] lets the page run those three scripts and its own, by its
//! hash, and send requests only to this origin. GraphiQL adds `<style>`
//! elements as it runs, for its dialogs and menus, so styles are allowed
//! inline: `'unsafe-inline'`, with no hash or nonce beside it, which would
//! turn it off. Inline styles cannot run script.

use axum::{
    http::{HeaderValue, header},
    response::{Html, IntoResponse},
};

/// The page. Change its script, and its hash in [`POLICY`] changes too:
/// the test `graphiql_serves_the_pinned_page_under_its_policy`, in
/// `tests/api/graphiql.rs`, says what it must be.
const PAGE: &str = include_str!("graphiql.html");

/// The page's Content Security Policy: nothing but what it names.
/// Scripts: the three files the page loads, by their exact addresses, and
/// its own script, by the SHA-256 of its text. Styles: GraphiQL's
/// stylesheet, and inline styles. Requests: this origin alone. Images and
/// fonts: `data:` URLs alone, which GraphiQL's stylesheet and the page's
/// icon use. No `<base>`, no form submission, and no page may frame it.
pub(crate) const POLICY: &str = concat!(
    "default-src 'none'; ",
    "script-src https://unpkg.com/react@18.3.1/umd/react.production.min.js ",
    "https://unpkg.com/react-dom@18.3.1/umd/react-dom.production.min.js ",
    "https://unpkg.com/graphiql@4.1.2/graphiql.min.js ",
    "'sha256-4qODyhJxO7czmFDzCPSjowF0SrNL+5aE96viuQEJs3U='; ",
    "style-src https://unpkg.com/graphiql@4.1.2/graphiql.min.css 'unsafe-inline'; ",
    "connect-src 'self'; ",
    "img-src data:; ",
    "font-src data:; ",
    "base-uri 'none'; ",
    "form-action 'none'; ",
    "frame-ancestors 'none'",
);

/// `GET /graphql`: the page, under [`POLICY`]. Browsers send unpkg.com no
/// `Referer`, so it does not learn the API's address, and take the page
/// for nothing but HTML.
pub(crate) async fn page() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(POLICY),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
            (
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
        ],
        Html(PAGE),
    )
}
