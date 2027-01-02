//! Waiting for a unique key whose job another dispatch is still queuing.

use std::time::Duration;

use jobs_domain::JobId;
use kernel::{AppError, TimeDelta};
use platform::busy::OutOfTime;
use tokio::time::Instant;

/// How long a dispatch waits for another to queue the job that holds its
/// key, from when it first asks for the key.
const LONGEST: Duration = Duration::from_secs(5);

/// How long it waits before it first asks again, then twice as long each
/// time, up to [`AT_MOST`].
const AT_FIRST: Duration = Duration::from_millis(20);
const AT_MOST: Duration = Duration::from_secs(1);

/// A dispatch's wait for a key.
pub(crate) struct Wait {
    since: Instant,
    next: Duration,
}

impl Wait {
    pub(crate) fn new() -> Self {
        Self {
            since: Instant::now(),
            next: AT_FIRST,
        }
    }

    /// How long ago the dispatch first asked for its key.
    pub(crate) fn so_far(&self) -> TimeDelta {
        TimeDelta::from_std(self.since.elapsed()).unwrap_or_default()
    }

    /// Waits before the dispatch asks for its key again, since `holder`, the
    /// job that holds it, is still being queued. Fails once this has lasted
    /// for [`LONGEST`].
    pub(crate) async fn for_the_queuing_of(&mut self, holder: JobId) -> Result<(), AppError> {
        let left = LONGEST.saturating_sub(self.since.elapsed());
        if left.is_zero() {
            let cause = format!(
                "job {holder}, which holds the same unique key, was still being queued after {}s",
                LONGEST.as_secs()
            );
            return Err(AppError::internal(OutOfTime(cause)));
        }
        tokio::time::sleep(self.next.min(left)).await;
        self.next = (self.next * 2).min(AT_MOST);
        Ok(())
    }
}
