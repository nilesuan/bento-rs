use std::sync::Arc;

use jobs_domain::DeadJobRepository;
use kernel::AppError;

/// Says how many dead jobs are kept: those that wait for an admin, until
/// their retention period ends. `framework` exports it as a metric (ADR 0112).
/// Only the system asks, so it takes no actor (ADR 0033).
#[derive(Clone)]
pub struct CountDeadJobs {
    dead: Arc<dyn DeadJobRepository>,
}

impl CountDeadJobs {
    pub fn new(dead: Arc<dyn DeadJobRepository>) -> Self {
        Self { dead }
    }

    pub async fn execute(&self) -> Result<u64, AppError> {
        self.dead.count().await
    }
}

#[cfg(test)]
mod tests {
    use kernel::Actor;

    use crate::testing::{Jobs, at, enqueue, kill};

    #[tokio::test]
    async fn a_dead_job_counts_until_an_admin_deals_with_it() {
        let jobs = Jobs::new();
        let count = async || jobs.at(at(0)).count_dead_jobs.execute().await.unwrap();
        let retried = kill(&jobs, at(0)).await;
        let deleted = kill(&jobs, at(1)).await;
        assert_eq!(count().await, 2);

        let admin = Actor::system();
        let use_cases = jobs.at(at(2));
        let retry = use_cases.retry_dead_job.execute(&admin, retried).await;
        retry.unwrap();
        assert_eq!(count().await, 1, "it is queued again");
        let delete = use_cases.delete_dead_job.execute(&admin, deleted).await;
        delete.unwrap();
        assert_eq!(count().await, 0);

        enqueue(&jobs, at(3)).await;
        assert_eq!(count().await, 0, "a job that waits is not dead");
    }
}
