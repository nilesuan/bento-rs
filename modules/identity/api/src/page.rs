//! The page where a person lets an app into their account, or says no,
//! `GET /oauth/authorize` (ADR 0165). The app opens it in their browser,
//! with OAuth's authorization request as its query.
//!
//! It is `page.html`, a fixed string: the server puts nothing in it, whatever
//! the query says. Its script calls the two routes of
//! [`authorize`](crate::authorize) with that query, and writes what they
//! answer as text. It keeps nothing, in a cookie or anywhere else, so it
//! asks for the password each time.
//!
//! [`POLICY`] lets it run its own script and style alone, each by its hash,
//! and call this origin alone. No other page may frame it, so that none can
//! have a person click what they do not see.

use axum::{
    extract::State,
    http::{HeaderName, HeaderValue, header},
    response::{Html, IntoResponse, Response},
};
use identity_application::IdentityUseCases;
use web::ApiResult;

/// Where the page is, for apps to open.
pub const AUTHORIZE_PATH: &str = "/oauth/authorize";

/// The page. Change its script or its style, and its hash in [`POLICY`]
/// changes too: the test `the_page_is_one_fixed_page_that_runs_nothing_but_its_own`
/// says what it must be.
const PAGE: &str = include_str!("page.html");

/// The page's Content Security Policy: nothing but what it names. Its own
/// script and style, by the SHA-256 of their text. Requests: this origin
/// alone. Images: `data:` URLs alone, for its empty icon. No `<base>`, no
/// form that submits itself, and no page may frame it.
const POLICY: &str = concat!(
    "default-src 'none'; ",
    "script-src 'sha256-FkYPapNXH89Sxb2Xb8W6AnuKkNureftkeL97DUj/GEg='; ",
    "style-src 'sha256-gfVmgqsUUAlqA0il+su53ZZ77JOrXHQdvBFjZ0J0OxE='; ",
    "connect-src 'self'; ",
    "img-src data:; ",
    "base-uri 'none'; ",
    "form-action 'none'; ",
    "frame-ancestors 'none'",
);

/// What the page is served with, besides its type. Its address holds the
/// app's request, so no site that the browser goes on to is told it, and no
/// cache keeps the page.
///
/// It sets no `Cross-Origin-Opener-Policy`: an app may open the page in a
/// window of its own, and wait there for the answer.
const HEADERS: [(HeaderName, HeaderValue); 4] = [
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
    (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
];

/// `GET /oauth/authorize`: the page, under [`POLICY`], whatever its query
/// says. A server that lets no app in has none, as it has no
/// [`metadata`](crate::metadata), whose errors this answers.
pub(crate) async fn page(State(use_cases): State<IdentityUseCases>) -> ApiResult<Response> {
    let describe = &use_cases.app_sign_in()?.describe_app_sign_in;
    describe.execute().await?;
    Ok((HEADERS, Html(PAGE)).into_response())
}
