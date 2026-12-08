use std::sync::Arc;

use jobs_domain::{JobCatalog, JobId, JobQueue, JobsError, MAX_PAYLOAD_BYTES, QueuedJob};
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
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

impl EnqueueJob {
    pub fn new(queue: Arc<dyn JobQueue>, catalog: Arc<JobCatalog>, clock: Arc<dyn Clock>) -> Self {
        Self {
            queue,
            catalog,
            clock,
        }
    }

    /// Queues `job`, due from its `run_at` or now, and returns its id.
    /// `trace` is the trace that queues it, which each try links to. Fails
    /// if no module declares the job's kind, or if its payload is larger
    /// than [`MAX_PAYLOAD_BYTES`]: both are bugs.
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
        let queued = QueuedJob::new(
            JobId::generate(),
            kind,
            job.payload(),
            job.run_at().unwrap_or(now),
            now,
            trace,
        );
        // A new id, so the queue adds it: no job there has that id.
        self.queue.push(&queued).await?;
        Ok(queued.id().as_uuid())
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error as _;

    use chrono::TimeDelta;
    use kernel::ErrorKind;

    use super::*;
    use crate::testing::{DELETE_CONTENT, Jobs, at};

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
