use std::{sync::Arc, time::Duration};

use chrono::TimeDelta;
use jobs_domain::{ClaimedJob, DeadJobRepository, JobCatalog, JobQueue};
use kernel::{AppError, Clock, Job, JobKind};

use crate::finish_job::bury;

/// How much longer than the longest try a lease lasts: time for a worker
/// to end a try that has timed out.
pub const LEASE_GRACE: Duration = Duration::from_secs(60);

/// Claims due jobs for a worker, for one try each.
#[derive(Clone)]
pub struct ClaimJobs {
    queue: Arc<dyn JobQueue>,
    dead: Arc<dyn DeadJobRepository>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

impl ClaimJobs {
    pub fn new(
        queue: Arc<dyn JobQueue>,
        dead: Arc<dyn DeadJobRepository>,
        catalog: Arc<JobCatalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            queue,
            dead,
            catalog,
            clock,
        }
    }

    /// Claims up to `limit` due jobs, those due the longest first, and
    /// leases each for one try: for the longest timeout of any kind, and
    /// [`LEASE_GRACE`] more. The jobs of a worker that stops are claimed
    /// again when their leases run out.
    ///
    /// Returns the jobs to run. A job of a kind that no module declares any
    /// more, or one claimed more often than its kind allows tries because a
    /// worker stopped during its last try, is kept as a dead job instead.
    pub async fn execute(&self, limit: u32) -> Result<Vec<Claim>, AppError> {
        let now = self.clock.now();
        let lease = TimeDelta::from_std(self.catalog.longest_timeout() + LEASE_GRACE)
            .map_err(AppError::internal)?;
        let claimed = self.queue.claim(now, now + lease, limit).await?;
        let mut claims = Vec::with_capacity(claimed.len());
        for job in claimed {
            let queued = job.job();
            let reason = match self.catalog.find(queued.kind()) {
                Some(kind) if queued.attempts() <= kind.max_attempts() => {
                    claims.push(Claim { job, kind });
                    continue;
                }
                Some(kind) => {
                    let before = queued
                        .last_error()
                        .map(|error| format!(" The try before it failed: {error}"))
                        .unwrap_or_default();
                    format!(
                        "out of tries: the last of its {} tries never ended, as when its \
                         worker stops.{before}",
                        kind.max_attempts()
                    )
                }
                None => format!("no module declares the job kind {} any more", queued.kind()),
            };
            // This claim runs nothing: the job was tried one time fewer.
            let tries = queued.attempts().saturating_sub(1);
            match bury(&*self.queue, &*self.dead, &job, tries, &reason, now).await {
                Ok(()) => tracing::error!(
                    error = %reason,
                    job.id = %queued.id(),
                    job.kind = queued.kind(),
                    "the job died; an admin can retry it"
                ),
                Err(err) => tracing::error!(
                    error = ?err,
                    job.id = %queued.id(),
                    "could not keep a dead job; it will be claimed again"
                ),
            }
        }
        Ok(claims)
    }
}

/// A job claimed for one try: what the worker gives the handler of its
/// kind, then [`FinishJob`](crate::FinishJob).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub(crate) job: ClaimedJob,
    pub(crate) kind: JobKind,
}

impl Claim {
    pub fn kind(&self) -> JobKind {
        self.kind
    }

    /// The try, as its handler gets it.
    pub fn job(&self) -> Job {
        self.job.to_job(self.kind)
    }

    /// The trace that queued the job, as `server` wrote it.
    pub fn trace(&self) -> Option<&str> {
        self.job.job().trace()
    }
}

#[cfg(test)]
mod tests {
    use jobs_domain::{JobId, QueuedJob};
    use kernel::{Actor, PageRequest};

    use super::*;
    use crate::testing::{Jobs, at, enqueue, internal};

    #[tokio::test]
    async fn leases_jobs_for_the_longest_timeout_and_a_minute() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace

        assert_eq!(
            jobs.at(at(0)).claim_jobs.execute(10).await.unwrap().len(),
            1
        );

        assert!(
            jobs.at(at(lease - 1))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
        let again = jobs.at(at(lease)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(again[0].job().attempt(), 2, "its worker stopped");
    }

    #[tokio::test]
    async fn a_job_whose_last_try_never_ended_dies_when_it_is_claimed_again() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("the store did not answer")))
            .await
            .unwrap();
        // DELETE_CONTENT allows 2 tries: the second starts, and never ends.
        let second = jobs.at(at(3_600)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(second[0].job().attempt(), 2);

        let third = jobs.at(at(7_200)).claim_jobs.execute(10).await.unwrap();

        assert!(third.is_empty(), "not run a third time");
        let dead = jobs.dead_jobs().await;
        assert_eq!(dead.len(), 1);
        assert_eq!((dead[0].attempts, dead[0].died_at), (2, at(7_200)));
        assert!(
            dead[0].error.starts_with("out of tries"),
            "{}",
            dead[0].error
        );
        assert!(
            dead[0]
                .error
                .ends_with("internal: the store did not answer")
        );
    }

    #[tokio::test]
    async fn a_job_of_a_kind_no_module_declares_any_more_dies_when_claimed() {
        let jobs = Jobs::new();
        let gone = QueuedJob::new(JobId::generate(), "files:Gone", "{}", at(0), at(0), None);
        jobs.queue.push(&gone).await.unwrap();

        let claimed = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        assert!(claimed.is_empty());
        let dead = jobs
            .at(at(0))
            .list_dead_jobs
            .execute(&Actor::system(), None, PageRequest::default())
            .await
            .unwrap()
            .into_items();
        assert_eq!(dead[0].id, gone.id().as_uuid());
        assert_eq!(
            dead[0].error,
            "no module declares the job kind files:Gone any more"
        );
    }
}
