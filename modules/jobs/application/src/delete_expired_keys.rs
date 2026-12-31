use std::sync::Arc;

use jobs_domain::UniqueKeys;
use kernel::{AppError, Clock, TimeDelta};

/// Forgets the unique keys that expired a day ago: those that nothing takes
/// over, such as the deliveries of a webhook, each of which leaves a key of
/// its own (ADR 0228).
///
/// Each run forgets at most [`Self::BATCH_SIZE`], and runs again as
/// [`DeleteOldDeadJobs`](crate::DeleteOldDeadJobs) does. Only the system runs
/// it, so it takes no actor (ADR 0033).
#[derive(Clone)]
pub struct DeleteExpiredKeys {
    keys: Arc<dyn UniqueKeys>,
    clock: Arc<dyn Clock>,
}

/// How long a key is kept once it has expired. The job that holds it may only
/// be late, behind a backlog, and has its key again once it is claimed, if no
/// other job took it meanwhile.
const LATE_BY: TimeDelta = TimeDelta::days(1);

impl DeleteExpiredKeys {
    /// The most keys that a run forgets.
    pub const BATCH_SIZE: u32 = 1000;

    pub fn new(keys: Arc<dyn UniqueKeys>, clock: Arc<dyn Clock>) -> Self {
        Self { keys, clock }
    }

    /// Returns how many keys it forgot.
    pub async fn execute(&self) -> Result<u64, AppError> {
        self.keys
            .delete_expired_before(self.clock.now() - LATE_BY, Self::BATCH_SIZE)
            .await
    }
}

#[cfg(test)]
mod tests {
    use kernel::NewJob;

    use crate::testing::{DELETE_CONTENT, Jobs, at};

    /// Queues a job unique by `files/1` at `seconds`.
    async fn dispatch(jobs: &Jobs, seconds: i64) -> uuid::Uuid {
        let job = NewJob::new(DELETE_CONTENT, &"files/1").unwrap();
        let enqueue = jobs.at(at(seconds)).enqueue_job;
        let queued = enqueue.execute(job.unique_by("files/1"), None).await;
        queued.unwrap()
    }

    /// Runs the sweep once, at `seconds`.
    async fn sweep(jobs: &Jobs, seconds: i64) -> u64 {
        let sweep = jobs.at(at(seconds)).delete_expired_keys;
        sweep.execute().await.unwrap()
    }

    #[tokio::test]
    async fn a_key_is_forgotten_a_day_after_it_expired() {
        let jobs = Jobs::new();
        dispatch(&jobs, 0).await;
        // An hour after its job was due, then a day.
        let day_after = 3_600 + 86_400;

        assert_eq!(sweep(&jobs, day_after).await, 0);
        assert_eq!(sweep(&jobs, day_after + 1).await, 1);
        assert_eq!(sweep(&jobs, day_after + 1).await, 0);
    }

    /// A worker may be hours behind.
    #[tokio::test]
    async fn a_job_that_is_claimed_late_has_its_key_again() {
        let jobs = Jobs::new();
        let first = dispatch(&jobs, 0).await;
        let late = 3_600 + 86_000;
        assert_eq!(sweep(&jobs, late).await, 0);

        let claims = jobs.at(at(late)).claim_jobs.execute(10).await.unwrap();

        assert_eq!(claims[0].job().id(), first);
        assert_eq!(dispatch(&jobs, late + 1).await, first, "it runs");
    }
}
