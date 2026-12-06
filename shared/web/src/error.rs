use std::error::Error as _;

use async_graphql::ErrorExtensions;
use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use kernel::{AppError, ErrorKind};
use serde::Serialize;

/// An [`AppError`] on its way out over HTTP. Handlers return [`ApiResult`]
/// and use `?` on use-case results.
#[derive(Debug)]
pub struct ApiError(pub AppError);

pub type ApiResult<T> = Result<T, ApiError>;

impl From<AppError> for ApiError {
    fn from(err: AppError) -> Self {
        Self(err)
    }
}

/// RFC 9457 problem details, plus our stable `code`.
#[derive(Serialize)]
struct Problem<'a> {
    #[serde(rename = "type")]
    problem_type: &'static str,
    title: &'static str,
    status: u16,
    detail: &'a str,
    code: &'a str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let err = self.0;
        log_if_internal(&err);
        let status = status_for(err.kind());
        let mut response = problem(status, err.code(), err.message());
        if status == StatusCode::UNAUTHORIZED {
            // RFC 6750: a 401 names the scheme that would succeed.
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

/// A problem details response with our stable `code`, for what goes wrong
/// in HTTP itself, before any use case runs, and that no [`ErrorKind`]
/// names: a method that a route does not take (405), or a request that ran
/// out of time (503). Everything else is an [`AppError`], answered through
/// [`ApiError`]. The code follows the same rules (`request.timeout`): once
/// shipped, it never changes.
pub fn problem(status: StatusCode, code: &str, detail: &str) -> Response {
    let problem = Problem {
        problem_type: "about:blank",
        title: status.canonical_reason().unwrap_or("Error"),
        status: status.as_u16(),
        detail,
        code,
    };
    let mut response = (status, axum::Json(problem)).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    response
}

/// Turns an [`AppError`] into a GraphQL error. `extensions.code` follows the
/// Apollo convention (`NOT_FOUND`, `BAD_USER_INPUT`, ...) and
/// `extensions.reason` carries the stable `AppError` code.
///
/// Use it as `.map_err(graphql_error)?` in resolvers. Don't let `?` convert
/// an `AppError` implicitly: that drops the extensions.
pub fn graphql_error(err: AppError) -> async_graphql::Error {
    log_if_internal(&err);
    let code = graphql_code(err.kind());
    let reason = err.code();
    async_graphql::Error::new(err.message()).extend_with(|_, extensions| {
        extensions.set("code", code);
        extensions.set("reason", reason);
    })
}

fn status_for(kind: ErrorKind) -> StatusCode {
    match kind {
        ErrorKind::Validation => StatusCode::UNPROCESSABLE_ENTITY,
        ErrorKind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ErrorKind::Conflict => StatusCode::CONFLICT,
        ErrorKind::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorKind::Forbidden => StatusCode::FORBIDDEN,
        ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

fn graphql_code(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::Validation | ErrorKind::TooLarge => "BAD_USER_INPUT",
        ErrorKind::NotFound => "NOT_FOUND",
        ErrorKind::Conflict => "CONFLICT",
        ErrorKind::Unauthorized => "UNAUTHENTICATED",
        ErrorKind::Forbidden => "FORBIDDEN",
        ErrorKind::Internal => "INTERNAL_SERVER_ERROR",
    }
}

/// Internal errors are logged here, at the edge, with their source; the
/// caller only gets the generic message. The source is logged twice: in
/// `error` as an error, whose type and causes let error trackers such as
/// Sentry tell one failure from another, and in `details` in full, since
/// a JSON log keeps only an error's message.
fn log_if_internal(err: &AppError) {
    if err.kind() == ErrorKind::Internal {
        match err.source() {
            Some(source) => tracing::error!(error = source, details = ?source, "internal error"),
            None => tracing::error!(details = ?err, "internal error"),
        }
    }
}
