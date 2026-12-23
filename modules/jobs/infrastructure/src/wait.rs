//! Waiting for a unique key whose job another dispatch is still queuing.

use std::time::Duration;

use jobs_domain::JobId;
use kernel::AppError;
use tokio::time::Instant;

/// How long a dispatch waits for another to queue the job that holds its
/// key.
const LONGEST: Duration = Duration::from_secs(5);

/// How long it waits before it first asks again, then twice as long each
/// time, up to [`AT_MOST`].
const AT_FIRST: Duration = Duration::from_millis(20);
const AT_MOST: Duration = Duration::from_secs(1);

/// A dispatch's wait for a key: from the first time that it finds the key's
/// job still being queued.
pub(crate) struct Wait {
    ends: Option<Instant>,
    next: Duration,
}

impl Wait {
    pub(crate) fn new() -> Self {
        Self {
            ends: None,
            next: AT_FIRST,
        }
    }

    /// Waits before the dispatch asks for its key again, since `holder`, the
    /// job that holds it, is still being queued. Fails once this has lasted
    /// for [`LONGEST`].
    pub(crate) async fn for_the_queuing_of(&mut self, holder: JobId) -> Result<(), AppError> {
        let now = Instant::now();
        let ends = *self.ends.get_or_insert(now + LONGEST);
        let left = ends.saturating_duration_since(now);
        if left.is_zero() {
            return Err(AppError::internal(format!(
                "job {holder}, which holds the same unique key, was still being queued after {}s",
                LONGEST.as_secs()
            )));
        }
        tokio::time::sleep(self.next.min(left)).await;
        self.next = (self.next * 2).min(AT_MOST);
        Ok(())
    }
}
