use std::{error::Error as _, time::Duration};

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
        if let Some(wait) = err.retry_after() {
            // RFC 9110, section 10.2.3: how long to wait, in seconds.
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from(retry_after_secs(wait)),
            );
        }
        response
    }
}

/// A wait in whole seconds, rounded up, with a minimum of one second.
/// If the rounded wait exceeds the largest representable delay, returns
/// `u64::MAX` seconds.
pub fn retry_after_secs(wait: Duration) -> u64 {
    wait.as_secs()
        .saturating_add(u64::from(wait.subsec_nanos() > 0))
        .max(1)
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
/// `extensions.reason` carries the stable `AppError` code. A caller that
/// tried too often also gets `extensions.retryAfter`: the seconds to wait,
/// as REST's `Retry-After` header says.
///
/// Use it as `.map_err(graphql_error)?` in resolvers. Don't let `?` convert
/// an `AppError` implicitly: that drops the extensions.
pub fn graphql_error(err: AppError) -> async_graphql::Error {
    log_if_internal(&err);
    let code = graphql_code(err.kind());
    let reason = err.code();
    let retry_after = err.retry_after().map(retry_after_secs);
    async_graphql::Error::new(err.message()).extend_with(|_, extensions| {
        extensions.set("code", code);
        extensions.set("reason", reason);
        if let Some(secs) = retry_after {
            extensions.set("retryAfter", secs);
        }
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
        ErrorKind::TooManyRequests => StatusCode::TOO_MANY_REQUESTS,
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
        ErrorKind::TooManyRequests => "TOO_MANY_REQUESTS",
        ErrorKind::Internal => "INTERNAL_SERVER_ERROR",
    }
}

/// Internal errors are logged here, at the edge, with their source; the
/// caller only gets the generic message. The source is logged twice: in
/// `error` as an error, whose type and causes let error trackers such as
/// Sentry tell one failure from another, and in `details` in full, since
/// a JSON log keeps only an error's message.
///
/// [`ApiError`] and [`graphql_error`] call it. A route that answers in a
/// form of its own, as OAuth's token endpoint does, calls it before it
/// answers an internal error.
pub fn log_if_internal(err: &AppError) {
    if err.kind() == ErrorKind::Internal {
        match err.source() {
            Some(source) => tracing::error!(error = source, details = ?source, "internal error"),
            None => tracing::error!(details = ?err, "internal error"),
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::body::to_bytes;

    use super::*;

    #[test]
    fn waits_are_whole_seconds_rounded_up() {
        assert_eq!(retry_after_secs(Duration::from_secs(90)), 90);
        assert_eq!(retry_after_secs(Duration::from_millis(90_001)), 91);
        assert_eq!(retry_after_secs(Duration::from_millis(1)), 1);
        assert_eq!(retry_after_secs(Duration::ZERO), 1);
    }

    #[test]
    fn waits_that_cannot_be_rounded_up_are_capped() {
        assert_eq!(retry_after_secs(Duration::MAX), u64::MAX);
    }

    #[tokio::test]
    async fn too_many_requests_is_a_429_that_says_how_long_to_wait() {
        let err = AppError::too_many_requests(
            "test.too_many_attempts",
            "wait",
            Duration::from_millis(89_500),
        );

        let response = ApiError(err).into_response();

        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "90");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let problem: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(problem["status"], 429);
        assert_eq!(problem["title"], "Too Many Requests");
        assert_eq!(problem["code"], "test.too_many_attempts");
    }

    #[test]
    fn other_errors_say_nothing_of_waiting() {
        let response = ApiError(AppError::conflict("test.conflict", "no")).into_response();

        assert!(response.headers().get(header::RETRY_AFTER).is_none());
    }

    #[test]
    fn graphql_errors_carry_the_wait_too() {
        let err = graphql_error(AppError::too_many_requests(
            "test.too_many_attempts",
            "wait",
            Duration::from_secs(30),
        ));

        let extensions = serde_json::to_value(err.extensions).unwrap();
        assert_eq!(extensions["code"], "TOO_MANY_REQUESTS");
        assert_eq!(extensions["reason"], "test.too_many_attempts");
        assert_eq!(extensions["retryAfter"], 30);
        let other = graphql_error(AppError::conflict("test.conflict", "no"));
        let extensions = serde_json::to_value(other.extensions).unwrap();
        assert!(extensions.get("retryAfter").is_none());
    }
}
