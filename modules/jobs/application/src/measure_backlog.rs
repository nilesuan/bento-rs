use std::sync::Arc;

use jobs_domain::{Backlog, JobQueue};
use kernel::{AppError, Clock};

/// Says how many jobs are due and wait for a worker, and for how long the
/// one due the longest has waited. `framework` exports both as metrics (ADR
/// 0112). Only the system asks, so it takes no actor (ADR 0033).
#[derive(Clone)]
pub struct MeasureBacklog {
    queue: Arc<dyn JobQueue>,
    clock: Arc<dyn Clock>,
}

impl MeasureBacklog {
    pub fn new(queue: Arc<dyn JobQueue>, clock: Arc<dyn Clock>) -> Self {
        Self { queue, clock }
    }

    pub async fn execute(&self) -> Result<Backlog, AppError> {
        self.queue.backlog(self.clock.now()).await
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::{Jobs, at, enqueue};

    #[tokio::test]
    async fn a_job_waits_from_the_time_it_is_due_until_a_worker_takes_it() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(60)).await;
        enqueue(&jobs, at(90)).await;
        let backlog = async |seconds| {
            let measured = jobs.at(at(seconds)).measure_backlog.execute().await;
            let backlog = measured.unwrap();
            (
                backlog.due,
                backlog.longest_wait.map(|wait| wait.num_seconds()),
            )
        };

        assert_eq!(backlog(59).await, (0, Some(0)), "none is due yet");
        assert_eq!(backlog(100).await, (2, Some(40)));
        let claimed = jobs.at(at(100)).claim_jobs.execute(1).await.unwrap();
        assert_eq!(claimed.len(), 1);
        assert_eq!(backlog(100).await, (1, Some(10)), "the other one");
    }
}
