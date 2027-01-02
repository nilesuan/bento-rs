//! A server that has more to do than it can take says so to the request that
//! it gives up, and is not taken for one that is broken
//! ([ADR 0248](../../../docs/adr/0248-answer-503-while-the-database-is-busy.md)).

use std::sync::Arc;

use async_graphql::ErrorExtensions as _;
use axum::{http::StatusCode, response::Response};
use kernel::{AppError, ErrorKind};

use crate::problem;

/// The stable code of what a request gets that the server was too busy for:
/// a problem's `code` over REST, with 503, and `extensions.reason` over
/// GraphQL. Once shipped, it never changes.
pub const SERVER_BUSY: &str = "request.server_busy";

/// True of a database that has gone as well. A use case gives up wherever it
/// waits, which may be after a write.
const MESSAGE: &str = "the server cannot finish the request for now; what it wrote before it gave \
     up may have been saved";

/// Tells, by the internal error that a request ended with, whether the server
/// was only busy. `framework` has one for each request, since this crate
/// cannot say what the errors of a database look like.
pub trait TellsBusy: Send + Sync {
    /// Whether `err`, an internal error, is that of a server which is busy.
    fn is_busy(&self, err: &AppError) -> bool;

    /// Logs such an error, or leaves it out: as many requests as callers send
    /// may meet one.
    fn log(&self, err: &AppError);
}

tokio::task_local! {
    /// Set while a request runs within [`telling_busy`].
    static TELLS: Arc<dyn TellsBusy>;
}

/// Runs `request`, whose internal errors `tells` then sorts: those that say
/// that the server is busy are answered as [`SERVER_BUSY`], and logged as it
/// does. Anywhere else, each is answered and logged as a failure.
pub async fn telling_busy<F: Future>(tells: Arc<dyn TellsBusy>, request: F) -> F::Output {
    TELLS.scope(tells, request).await
}

/// Whether `err` says that the server is busy, within a request that
/// `framework` serves. [`ApiError`](crate::ApiError) and
/// [`graphql_error`](crate::graphql_error) ask it. So does a route that
/// answers in a form of its own, for its 503.
pub fn is_busy(err: &AppError) -> bool {
    asked_of(err, |tells| tells.is_busy(err))
}

/// Logs `err` if it says that the server is busy, and answers whether it does.
pub(crate) fn logged_as_busy(err: &AppError) -> bool {
    asked_of(err, |tells| {
        let is_busy = tells.is_busy(err);
        if is_busy {
            tells.log(err);
        }
        is_busy
    })
}

fn asked_of(err: &AppError, ask: impl FnOnce(&dyn TellsBusy) -> bool) -> bool {
    err.kind() == ErrorKind::Internal && TELLS.try_with(|tells| ask(&**tells)).unwrap_or(false)
}

/// What a request gets over REST. `framework` adds `Retry-After` where it
/// wrote nothing.
pub(crate) fn response() -> Response {
    problem(StatusCode::SERVICE_UNAVAILABLE, SERVER_BUSY, MESSAGE)
}

/// What a field gets over GraphQL. `framework` adds `retryAfter` where its
/// operation wrote nothing.
pub(crate) fn graphql() -> async_graphql::Error {
    async_graphql::Error::new(MESSAGE).extend_with(|_, extensions| {
        extensions.set("code", "SERVICE_UNAVAILABLE");
        extensions.set("reason", SERVER_BUSY);
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::{
        body::to_bytes,
        http::header::{CONTENT_TYPE, RETRY_AFTER},
        response::IntoResponse as _,
    };
    use kernel::testing::TracedErrors;
    use serde_json::{Value, json};

    use super::*;
    use crate::{ApiError, graphql_error};

    /// Takes an error with the cause [`BUSY`], or with none, for a busy
    /// server's, and counts those that it is given to log.
    #[derive(Default)]
    struct Says(AtomicUsize);

    const BUSY: &str = "every connection is in use";

    impl TellsBusy for Says {
        fn is_busy(&self, err: &AppError) -> bool {
            std::error::Error::source(err).is_none_or(|cause| cause.to_string() == BUSY)
        }

        fn log(&self, _: &AppError) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// What a use case's error is over REST, its status with its problem,
    /// and over GraphQL, its error; and how many `ERROR`s it took to log it
    /// twice.
    async fn answers(err: fn() -> AppError) -> (StatusCode, Value, Value, usize) {
        let traced = TracedErrors::start();
        let response = ApiError(err()).into_response();
        let over_graphql = serde_json::to_value(graphql_error(err())).unwrap();
        let status = response.status();
        assert_eq!(response.headers()[CONTENT_TYPE], "application/problem+json");
        assert!(!response.headers().contains_key(RETRY_AFTER));
        let problem = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let problem = serde_json::from_slice(&problem).unwrap();
        (status, problem, over_graphql, traced.events().len())
    }

    #[tokio::test]
    async fn a_request_that_the_server_is_too_busy_for_gets_a_503_and_is_no_error_in_the_log() {
        let says = Arc::new(Says::default());
        let err = || AppError::internal(BUSY);

        let (status, problem, over_graphql, errors) =
            telling_busy(says.clone(), answers(err)).await;

        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(problem["status"], 503);
        assert_eq!(problem["code"], "request.server_busy");
        // Who asked may have written something, and is not told otherwise.
        let detail = problem["detail"].as_str().unwrap();
        assert!(detail.ends_with("may have been saved"), "{detail}");
        assert_eq!(over_graphql["message"], detail);
        assert_eq!(
            over_graphql["extensions"],
            json!({ "code": "SERVICE_UNAVAILABLE", "reason": "request.server_busy" })
        );
        assert_eq!(errors, 0);
        assert_eq!(says.0.load(Ordering::Relaxed), 2, "each, once");
    }

    /// The same error ends a job, or a route that the project puts around
    /// `framework`'s, where nobody can tell a busy server from a broken one.
    #[tokio::test]
    async fn any_other_failure_is_a_500_and_an_error_in_the_log_as_is_one_outside_a_request() {
        let broken = || AppError::internal("relation \"orders.orders\" does not exist");
        let busy = || AppError::internal(BUSY);
        let says = Arc::new(Says::default());

        for answers in [
            telling_busy(says.clone(), answers(broken)).await,
            answers(busy).await,
        ] {
            let (status, problem, over_graphql, errors) = answers;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(problem["code"], "internal");
            assert_eq!(
                over_graphql["extensions"],
                json!({ "code": "INTERNAL_SERVER_ERROR", "reason": "internal" })
            );
            assert_eq!(errors, 2, "one for each");
        }
        assert_eq!(says.0.load(Ordering::Relaxed), 0);
    }

    /// Only what has no code of its own may say that the server is busy.
    #[tokio::test]
    async fn an_error_that_a_module_gave_a_code_keeps_it() {
        let err = || AppError::conflict("orders.cancelled", "it is cancelled");

        let (status, problem, over_graphql, _) =
            telling_busy(Arc::new(Says::default()), answers(err)).await;

        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(problem["code"], "orders.cancelled");
        assert_eq!(over_graphql["extensions"]["reason"], "orders.cancelled");
    }
}
