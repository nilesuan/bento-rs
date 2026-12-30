//! How long a command's call to a use case may take. No request times it out,
//! and what it waits for may never come: a row that another session keeps
//! locked, or a RabbitMQ broker that is short of memory or disk.

use std::time::Duration;

use kernel::{AppError, ErrorKind};

/// What `call` answers. Once it has taken `limit`, as long as a request may
/// (`APP_REQUEST_TIMEOUT_SECS`), it is stopped, and this fails with the code
/// that a request then answers.
pub(crate) async fn within<T>(
    limit: Duration,
    call: impl Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    let left = "what it wrote before then may have been saved";
    within_or_say(limit, left, call).await
}

/// As [`within`], where `left` says what a call that was stopped may leave
/// behind, for whoever has to put it right.
pub(crate) async fn within_or_say<T>(
    limit: Duration,
    left: &str,
    call: impl Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::time::timeout(limit, call).await.map_err(|_| {
        AppError::new(
            ErrorKind::Internal,
            "request.timeout",
            format!(
                "it took longer than {} seconds, and was stopped; {left}",
                limit.as_secs_f64()
            ),
        )
    })?
}
