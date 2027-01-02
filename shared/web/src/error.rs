use std::{error::Error as _, fmt::Display, time::Duration};

use async_graphql::ErrorExtensions;
use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use kernel::{AppError, ErrorKind};
use serde::Serialize;
use utoipa::ToSchema;

use crate::busy;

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

/// RFC 9457 problem details, plus our stable `code`: the body of every
/// error but the OAuth token endpoint's, as `application/problem+json`.
// The OpenAPI document's `Problem`, which `crate::ApiConventions` gives
// every operation as its `default` response.
#[derive(Serialize, ToSchema)]
pub struct Problem<'a> {
    /// Always `about:blank`: the status and the `code` say what went wrong.
    #[serde(rename = "type")]
    problem_type: &'static str,
    /// The status's reason phrase, such as `Not Found`.
    title: &'static str,
    /// The HTTP status code.
    status: u16,
    /// What went wrong, for a person to read. It may change: never match on it.
    detail: &'a str,
    /// The stable code of the error, such as `users.email_taken`. Once
    /// shipped, it never changes: match on it.
    code: &'a str,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let err = self.0;
        log_if_internal(&err);
        if busy::is_busy(&err) {
            return busy::response();
        }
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

/// A wait in whole seconds, rounded up, and at least one: a client that
/// waits that long is not refused for waiting too little. A wait past
/// `u64::MAX` seconds, which no limit makes, is `u64::MAX`.
pub fn retry_after_secs(wait: Duration) -> u64 {
    let secs = wait
        .as_secs()
        .saturating_add(u64::from(wait.subsec_nanos() > 0));
    secs.max(1)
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

/// On the response of a request that the server failed, when another that
/// failed as it did was logged a moment before: the server leaves it out of
/// the log, but not out of its span and the metrics. For a failure that
/// callers can cause as often as they send requests, so that they do not
/// decide how much is logged. Whatever sets it leaves the cause out too.
#[derive(Debug, Clone, Copy)]
pub struct Unlogged;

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
    if busy::is_busy(&err) {
        return busy::graphql();
    }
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

/// A value for a GraphQL `Int` field, which holds 32 bits.
///
/// The GraphQL specification says that a value outside them is a field
/// error, never a number: so it is here, an internal one, whose log names
/// the value as `what()` says, such as "the total of order 0193…". Use it
/// where a field holds a wider number than every value it may send, such as
/// a row stored before its limit existed. REST sends the value whole.
pub fn graphql_int<T>(value: T, what: impl FnOnce() -> String) -> async_graphql::Result<i32>
where
    T: TryInto<i32> + Copy + Display,
{
    value.try_into().map_err(|_| {
        graphql_error(AppError::internal(format!(
            "{}, {value}, is outside GraphQL's Int, which holds 32 bits",
            what()
        )))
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
/// caller only gets the generic message. The source is the event's
/// `error`, as an error, whose type and causes let error trackers such as
/// Sentry tell one failure from another. `details` holds the
/// [`AppError`]'s `Debug`: its kind and code, and the message of each of
/// its causes, since a JSON log keeps only an error's message. It holds no
/// cause's own `Debug`, which may quote what no log may: a database
/// error's quotes the values of the row that broke a constraint.
///
/// One that says only that the server [is busy](crate::is_busy) is no
/// `ERROR`: `framework` logs it as a `WARN`, and not each of them.
///
/// [`ApiError`] and [`graphql_error`] call it. A route that answers in a
/// form of its own, as OAuth's token endpoint does, calls it before it
/// answers an internal error.
pub fn log_if_internal(err: &AppError) {
    if err.kind() == ErrorKind::Internal && !busy::logged_as_busy(err) {
        match err.source() {
            Some(source) => tracing::error!(error = source, details = ?err, "internal error"),
            None => tracing::error!(details = ?err, "internal error"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt;

    use async_graphql::Value;
    use axum::body::to_bytes;
    use kernel::testing::TracedErrors;

    use super::*;

    const VIOLATION: &str = r#"duplicate key value violates unique constraint "users_email_key""#;

    /// What Postgres answers a second sign-up with the same address, as
    /// sqlx holds it: its message names the constraint that the row broke,
    /// and only its `Debug` quotes the row's values, in Postgres's detail.
    struct UniqueViolation;

    impl fmt::Display for UniqueViolation {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(VIOLATION)
        }
    }

    impl fmt::Debug for UniqueViolation {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("PgDatabaseError")
                .field("message", &VIOLATION)
                .field("detail", &"Key (email)=(ada@example.com) already exists.")
                .field("constraint", &"users_email_key")
                .finish()
        }
    }

    impl std::error::Error for UniqueViolation {}

    /// Error trackers get the cause as the error; the logs get the rest in
    /// `details`, each cause's message among it, but never what only a
    /// cause's `Debug` holds.
    #[test]
    fn an_internal_error_is_logged_without_what_only_its_causes_debug_holds() {
        let traced = TracedErrors::start();
        let email_taken = || AppError::internal(UniqueViolation);

        drop(ApiError(email_taken()).into_response());
        drop(graphql_error(email_taken()));

        let events = traced.events();
        assert_eq!(
            events.len(),
            2,
            "one over REST, one over GraphQL: {events:?}"
        );
        for event in &events {
            assert_eq!(event.message, "internal error");
            assert_eq!(event.errors["error"], [VIOLATION]);
            let details = &event.fields["details"];
            assert!(!details.contains("ada@example.com"), "{details}");
            assert!(
                details.contains("Internal") && details.contains("users_email_key"),
                "{details}"
            );
        }
    }

    #[test]
    fn waits_are_whole_seconds_rounded_up() {
        assert_eq!(retry_after_secs(Duration::from_secs(90)), 90);
        assert_eq!(retry_after_secs(Duration::from_millis(90_001)), 91);
        assert_eq!(retry_after_secs(Duration::from_millis(1)), 1);
        assert_eq!(retry_after_secs(Duration::ZERO), 1);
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

    #[test]
    fn an_int_holds_what_fits_in_32_bits() {
        assert_eq!(graphql_int(i64::from(i32::MAX), String::new), Ok(i32::MAX));
        assert_eq!(graphql_int(i64::from(i32::MIN), String::new), Ok(i32::MIN));
        assert_eq!(graphql_int(0_u64, String::new), Ok(0));
    }

    #[test]
    fn a_value_an_int_cannot_hold_is_an_internal_error() {
        for err in [
            graphql_int(i64::from(i32::MAX) + 1, || "a total".to_owned()),
            graphql_int(i64::from(i32::MIN) - 1, || "a total".to_owned()),
            graphql_int(u64::MAX, || "a size".to_owned()),
        ]
        .map(|result| result.expect_err("out of range"))
        {
            assert_eq!(err.message, "internal error", "the value is only logged");
            let extensions = err.extensions.expect("extensions");
            assert_eq!(
                extensions.get("code"),
                Some(&Value::from("INTERNAL_SERVER_ERROR"))
            );
            assert_eq!(extensions.get("reason"), Some(&Value::from("internal")));
        }
    }
}
