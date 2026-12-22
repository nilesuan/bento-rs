use std::sync::Arc;

use jobs_domain::{
    JobCatalog, JobId, JobQueue, JobsError, KEY_HOLD, MAX_PAYLOAD_BYTES, QueuedJob, UniqueKey,
    UniqueKeys,
};
use kernel::{AppError, Clock, NewJob};
use uuid::Uuid;

/// Queues a job that a module asks for: the jobs module's side of
/// `kernel::Jobs`, which `server` implements with it.
///
/// It takes no actor. Modules queue jobs from use cases that have already
/// authorized their caller, and every job runs as the system.
#[derive(Clone)]
pub struct EnqueueJob {
    queue: Arc<dyn JobQueue>,
    keys: Arc<dyn UniqueKeys>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

impl EnqueueJob {
    pub fn new(
        queue: Arc<dyn JobQueue>,
        keys: Arc<dyn UniqueKeys>,
        catalog: Arc<JobCatalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            queue,
            keys,
            catalog,
            clock,
        }
    }

    /// Queues `job`, due from its `run_at` or now, and returns its id.
    /// `trace` is the trace that queues it, which each try links to. Fails
    /// if no module declares the job's kind, or if its payload is larger
    /// than [`MAX_PAYLOAD_BYTES`]: both are bugs.
    ///
    /// A job unique by a key takes the key first, to expire [`KEY_HOLD`]
    /// after the job is due. While another job of its kind holds the key,
    /// this queues nothing and returns that job's id. If queuing fails
    /// once the key is taken, the key is released again, so that a failed
    /// dispatch never holds it.
    pub async fn execute(&self, job: NewJob, trace: Option<String>) -> Result<Uuid, AppError> {
        let kind = job.kind().name();
        if self.catalog.find(kind).is_none() {
            return Err(JobsError::UnknownKind(kind.to_owned()).into());
        }
        let bytes = job.payload().len();
        if bytes > MAX_PAYLOAD_BYTES {
            return Err(JobsError::PayloadTooLarge {
                kind: kind.to_owned(),
                bytes,
            }
            .into());
        }
        let now = self.clock.now();
        let id = JobId::generate();
        let key = job.unique_key().map(UniqueKey::of);
        let queued = QueuedJob::new(
            id,
            kind,
            job.payload(),
            job.run_at().unwrap_or(now),
            now,
            trace,
        )
        .with_unique_key(key);
        if let Some(key) = key {
            let holder = self
                .keys
                .take(kind, key, id, now, queued.run_at() + KEY_HOLD)
                .await?;
            if holder != id {
                tracing::debug!(
                    job.id = %holder,
                    job.kind = kind,
                    "a job with the same key waits or runs; nothing queued"
                );
                return Ok(holder.as_uuid());
            }
        }
        // A new id, so the queue adds it: no job there has that id.
        if let Err(err) = self.queue.push(&queued).await {
            if let Some(key) = key {
                release(&*self.keys, &queued, key).await;
            }
            return Err(err);
        }
        Ok(id.as_uuid())
    }
}

/// Frees the key that `job` holds, `key`, once it has left the queue or
/// never reached it. A failure is logged: the key frees itself when it
/// expires.
pub(crate) async fn release(keys: &dyn UniqueKeys, job: &QueuedJob, key: UniqueKey) {
    if let Err(err) = keys.release(job.kind(), key, job.id()).await {
        tracing::warn!(
            error = ?err,
            job.id = %job.id(),
            job.kind = job.kind(),
            "could not release a job's unique key; it frees itself when it expires, \
             within an hour"
        );
    }
}

/// Keeps the key of `job`, if it holds one, until [`KEY_HOLD`] after
/// `due`, when the job is next due. A failure is logged: the key may then
/// expire while the job waits or runs, and a dispatch queue another.
pub(crate) async fn refresh(keys: &dyn UniqueKeys, job: &QueuedJob, due: kernel::Timestamp) {
    let Some(key) = job.unique_key() else {
        return;
    };
    if let Err(err) = keys
        .refresh(job.kind(), key, job.id(), due + KEY_HOLD)
        .await
    {
        tracing::warn!(
            error = ?err,
            job.id = %job.id(),
            job.kind = job.kind(),
            "could not keep a job's unique key; once it expires, a job with the same key \
             can be queued beside it"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use kernel::{ErrorKind, TimeDelta};

    use super::*;
    use crate::testing::{DELETE_CONTENT, Jobs, at, internal};

    #[tokio::test]
    async fn queues_a_job_due_now_with_the_trace_that_queued_it() {
        let jobs = Jobs::new();
        let job = NewJob::new(DELETE_CONTENT, &"files/1").unwrap();

        let id = jobs
            .at(at(0))
            .enqueue_job
            .execute(job, Some("trace".to_owned()))
            .await
            .unwrap();

        let claimed = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(claimed.len(), 1);
        let run = claimed[0].job();
        assert_eq!(
            (run.id(), run.kind(), run.attempt()),
            (id, DELETE_CONTENT, 1)
        );
        assert_eq!(run.payload::<String>().unwrap(), "files/1");
        assert_eq!(claimed[0].trace(), Some("trace"));
    }

    /// A job unique by `key`, of `files:DeleteContent`.
    fn unique(key: &str) -> NewJob {
        NewJob::new(DELETE_CONTENT, &key).unwrap().unique_by(key)
    }

    #[tokio::test]
    async fn a_second_job_with_a_key_while_the_first_waits_queues_nothing() {
        let jobs = Jobs::new();

        let first = jobs
            .at(at(0))
            .enqueue_job
            .execute(unique("files/1"), None)
            .await
            .unwrap();
        let second = jobs
            .at(at(1))
            .enqueue_job
            .execute(unique("files/1"), None)
            .await
            .unwrap();

        assert_eq!(second, first, "the id of the job that waits");
        let claimed = jobs.at(at(1)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(
            claimed
                .iter()
                .map(|claim| claim.job().id())
                .collect::<Vec<_>>(),
            [first],
            "one job queued"
        );
    }

    /// Queues a job unique by `key` at `now`, and returns its id.
    async fn dispatch(jobs: &Jobs, now: kernel::Timestamp, key: &str) -> Uuid {
        jobs.at(now)
            .enqueue_job
            .execute(unique(key), None)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_job_with_a_key_keeps_it_while_it_runs_and_is_tried_again() {
        let jobs = Jobs::new();
        let first = dispatch(&jobs, at(0), "files/1").await;
        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        assert_eq!(dispatch(&jobs, at(1), "files/1").await, first, "it runs");
        let hold = KEY_HOLD.num_seconds();
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace
        assert_eq!(
            dispatch(&jobs, at(hold + 1), "files/1").await,
            first,
            "the claim kept it until an hour after its lease ends"
        );
        let outcome = jobs
            .at(at(lease))
            .finish_job
            .execute(&claims[0], Err(internal("the store did not answer")))
            .await
            .unwrap();
        let crate::Outcome::Retried { at: again } = outcome else {
            panic!("{outcome:?}")
        };
        assert_eq!(
            dispatch(&jobs, again + KEY_HOLD - TimeDelta::seconds(1), "files/1").await,
            first,
            "it waits to be tried again"
        );
        assert_eq!(
            jobs.at(at(2 * hold + lease))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .iter()
                .map(|claim| claim.job().id())
                .collect::<Vec<_>>(),
            [first],
            "one job, all along"
        );
    }

    #[tokio::test]
    async fn a_job_that_succeeds_or_dies_frees_its_key() {
        let jobs = Jobs::new();
        let gone = || AppError::not_found("files.not_found", "no file has that id");
        let mut used = Vec::new();
        for (n, outcome) in [Ok(()), Err(gone())].into_iter().enumerate() {
            let now = at(i64::try_from(n).unwrap() * 10);
            let id = dispatch(&jobs, now, "files/1").await;
            let claims = jobs.at(now).claim_jobs.execute(10).await.unwrap();
            jobs.at(now)
                .finish_job
                .execute(&claims[0], outcome)
                .await
                .unwrap();
            used.push(id);
        }
        // Out of tries: DELETE_CONTENT allows two, and the second never ends.
        let last = dispatch(&jobs, at(100), "files/1").await;
        let first = jobs.at(at(100)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(100))
            .finish_job
            .execute(&first[0], Err(internal("down")))
            .await
            .unwrap();
        assert_eq!(
            jobs.at(at(200)).claim_jobs.execute(10).await.unwrap().len(),
            1
        );
        assert!(
            jobs.at(at(10_000))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty(),
            "dead"
        );
        used.push(last);

        let next = dispatch(&jobs, at(10_001), "files/1").await;

        assert!(!used.contains(&next), "free again after each: {used:?}");
        assert_eq!(jobs.dead_jobs().await.len(), 2);
    }

    #[tokio::test]
    async fn an_expired_key_is_free_and_keys_are_kept_apart_by_kind() {
        let jobs = Jobs::new();
        let first = dispatch(&jobs, at(0), "files/1").await;
        let other_kind = jobs
            .at(at(0))
            .enqueue_job
            .execute(
                NewJob::new(crate::testing::SEND_RECEIPT, &"files/1")
                    .unwrap()
                    .unique_by("files/1"),
                None,
            )
            .await
            .unwrap();
        let later = jobs
            .at(at(0))
            .enqueue_job
            .execute(unique("files/1").at(at(7_200)), None)
            .await
            .unwrap();

        assert_ne!(other_kind, first, "a key of another kind");
        assert_eq!(later, first, "whenever the second is due");
        let expired = dispatch(&jobs, at(0) + KEY_HOLD, "files/1").await;
        assert_ne!(expired, first, "due an hour ago, and never claimed");
        assert_eq!(dispatch(&jobs, at(1) + KEY_HOLD, "files/1").await, expired);
    }

    /// A queue that does not answer.
    struct Down;

    #[async_trait::async_trait]
    impl JobQueue for Down {
        async fn push(&self, _: &QueuedJob) -> Result<bool, AppError> {
            Err(internal("the queue did not answer"))
        }

        async fn claim(
            &self,
            _: kernel::Timestamp,
            _: kernel::Timestamp,
            _: u32,
        ) -> Result<Vec<jobs_domain::ClaimedJob>, AppError> {
            Err(internal("the queue did not answer"))
        }

        async fn complete(&self, _: &jobs_domain::ClaimedJob) -> Result<bool, AppError> {
            Err(internal("the queue did not answer"))
        }

        async fn retry(
            &self,
            _: &jobs_domain::ClaimedJob,
            _: kernel::Timestamp,
            _: &str,
        ) -> Result<(), AppError> {
            Err(internal("the queue did not answer"))
        }

        async fn pass_over(
            &self,
            _: &jobs_domain::ClaimedJob,
            _: kernel::Timestamp,
            _: kernel::Timestamp,
        ) -> Result<(), AppError> {
            Err(internal("the queue did not answer"))
        }
    }

    #[tokio::test]
    async fn a_dispatch_that_fails_to_queue_frees_the_key_it_took() {
        let jobs = Jobs::new();
        let down = EnqueueJob::new(
            Arc::new(Down),
            jobs.keys.clone(),
            Arc::new(JobCatalog::new([DELETE_CONTENT]).unwrap()),
            Arc::new(kernel::FixedClock(at(0))),
        );

        let err = down.execute(unique("files/1"), None).await.unwrap_err();
        let id = dispatch(&jobs, at(1), "files/1").await;

        assert_eq!(err.kind(), ErrorKind::Internal);
        let claimed = jobs.at(at(1)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(claimed[0].job().id(), id, "queued: the key was free");
    }

    #[tokio::test]
    async fn a_job_for_later_waits_for_its_time() {
        let jobs = Jobs::new();
        let job = NewJob::new(DELETE_CONTENT, &"files/1").unwrap().at(at(60));

        jobs.at(at(0)).enqueue_job.execute(job, None).await.unwrap();

        assert!(
            jobs.at(at(59))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            jobs.at(at(60)).claim_jobs.execute(10).await.unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn refuses_a_payload_larger_than_every_queue_takes() {
        let jobs = Jobs::new();
        let largest = "x".repeat(MAX_PAYLOAD_BYTES - 2);
        let too_large = "x".repeat(MAX_PAYLOAD_BYTES - 1);
        let enqueue = |key: &str| {
            let job = NewJob::new(DELETE_CONTENT, &key).unwrap();
            let jobs = jobs.at(at(0));
            async move { jobs.enqueue_job.execute(job, None).await }
        };

        enqueue(&largest).await.expect("the largest payload");
        let err = enqueue(&too_large).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "a bug in the module");
        assert_eq!(
            err.source().map(ToString::to_string).as_deref(),
            Some(
                "the payload of a files:DeleteContent job is 65537 bytes, more than the 65536 \
                 a job may carry: put ids in it, not records"
            )
        );
        assert_eq!(
            jobs.at(at(0)).claim_jobs.execute(10).await.unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn refuses_a_kind_that_no_module_declares() {
        let jobs = Jobs::new();
        let job = NewJob::new(kernel::JobKind::new("files:Undeclared"), &()).unwrap();

        let err = jobs
            .at(at(0))
            .enqueue_job
            .execute(job, None)
            .await
            .unwrap_err();

        assert_eq!(
            err.kind(),
            ErrorKind::Internal,
            "a bug, not the caller's fault"
        );
        assert!(
            jobs.at(at(0) + TimeDelta::days(1))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
