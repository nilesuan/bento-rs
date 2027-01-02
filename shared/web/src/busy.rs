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

/// A use case gives up wherever it waits, which may be after a write.
const MESSAGE: &str = "the server has too much to do, and gave up on the request; what it wrote \
     before then may have been saved";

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
