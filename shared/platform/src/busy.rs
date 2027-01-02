//! Which errors say that a database, or a queue, has more to do than it can
//! take for now, and not that something is broken: `framework` answers a
//! request that ends with one 503, and not 500
//! ([ADR 0248](../../../docs/adr/0248-answer-503-while-the-database-is-busy.md)).

use std::{error::Error, iter::successors, sync::Arc};

use crate::crypto::KeysError;

/// What Postgres ends a statement with that waited too long for a lock, by a
/// `lock_timeout` or with `NOWAIT` (`lock_not_available`), and one that took
/// longer than its `statement_timeout`, or that somebody cancelled
/// (`query_canceled`).
const GIVEN_UP: [&str; 2] = ["55P03", "57014"];

/// The cause of an internal error where the code itself stopped to wait, for
/// a database or a queue that did not answer within a limit of its own:
///
/// ```
/// # use std::time::Duration;
/// # use kernel::AppError;
/// use platform::busy::OutOfTime;
///
/// # async fn ask(query: impl Future<Output = Result<(), AppError>>) -> Result<(), AppError> {
/// const LIMIT: Duration = Duration::from_secs(5);
/// tokio::time::timeout(LIMIT, query).await.map_err(|_| {
///     let cause = format!("the orders module's database did not answer within {LIMIT:?}");
///     AppError::internal(OutOfTime(cause))
/// })?
/// # }
/// ```
///
/// Only the log gets the text.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct OutOfTime(pub String);

/// Whether `err`, or an error that caused it, says that a wait was given up:
///
/// - for a connection: each of the pool's was in use for as long as anybody
///   waits for one, or Postgres took no new one;
/// - for a statement, which Postgres ended ([`GIVEN_UP`]);
/// - for an answer, after a limit of the code's own ([`OutOfTime`]).
///
/// A connection that breaks is no such error, nor is anything that Postgres
/// refuses.
pub fn is_busy(err: &(dyn Error + 'static)) -> bool {
    successors(Some(err), |&err| err.source()).any(says_so)
}

fn says_so(err: &(dyn Error + 'static)) -> bool {
    // An `Arc` shows its error's causes, and not the error itself.
    let shared = || err.downcast_ref::<Arc<sqlx::Error>>().map(Arc::as_ref);
    match err.downcast_ref().or_else(shared) {
        Some(sqlx::Error::PoolTimedOut) => true,
        Some(sqlx::Error::Database(refused)) => refused
            .code()
            .is_some_and(|code| GIVEN_UP.contains(&&*code)),
        Some(_) => false,
        None => {
            err.is::<OutOfTime>() || matches!(err.downcast_ref(), Some(KeysError::NoAnswer { .. }))
        }
    }
}

#[cfg(test)]
mod tests {
    use kernel::AppError;

    use super::*;

    /// As the edge asks: about what caused the error that a use case returns.
    fn busy(cause: impl Into<Box<dyn Error + Send + Sync>>) -> bool {
        is_busy(&AppError::internal(cause))
    }

    #[test]
    fn a_wait_that_was_given_up_is_found_however_deep() {
        let pool = || sqlx::Error::PoolTimedOut;
        let module = "users";

        assert!(busy(pool()));
        // As the audit module has it of another module's list.
        assert!(busy(AppError::internal(pool())));
        // As whoever waits for another task's read of a key has it.
        let source = Arc::new(pool());
        assert!(busy(KeysError::Database { module, source }));
        assert!(busy(KeysError::NoAnswer { module }));
        assert!(busy(OutOfTime("no answer within 5s".to_owned())));
    }

    #[test]
    fn what_is_broken_is_not_busy() {
        let module = "users";
        let broken = || sqlx::Error::Protocol("unexpected message".to_owned());

        assert!(!busy(broken()));
        assert!(!busy(sqlx::Error::PoolClosed));
        let source = Arc::new(broken());
        assert!(!busy(KeysError::Database { module, source }));
        assert!(!busy(KeysError::NoVersion { module }));
        assert!(!busy("the queue is full"));
        assert!(!is_busy(&AppError::conflict("tests.conflict", "no")));
    }
}
