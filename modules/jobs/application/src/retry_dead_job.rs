use std::sync::Arc;

use jobs_domain::{
    DeadJobRepository, JobCatalog, JobId, JobQueue, JobsError, QueuedJob,
    authorization::{self, GET_DEAD_JOB, RETRY_DEAD_JOB, on_dead_job},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

/// Queues a dead job again, to run as soon as a worker is free, with all
/// its tries ahead of it. It keeps its id, so its handler sees the same
/// job. Needs `jobs:RetryDeadJob` on `urn:bento::jobs:dead-job/<id>`, with its
/// `jobs:Kind`.
///
/// Retry a job once what killed it is fixed: a deploy, or the data it
/// needed. A job that dies again is a dead job again. A job of a kind that
/// no module declares any more fails with `jobs.kind_not_declared` (409),
/// and stays dead.
///
/// The retry is recorded with the forgetting of the dead job, once the job
/// is queued again: who retried it, and when (ADR 0049). The queue may be
/// another service, so the two share no transaction: if forgetting fails,
/// the request fails, and the job runs without a record of the retry.
#[derive(Clone)]
pub struct RetryDeadJob {
    authorizer: Arc<dyn Authorizer>,
    queue: Arc<dyn JobQueue>,
    dead: Arc<dyn DeadJobRepository>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

impl RetryDeadJob {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        queue: Arc<dyn JobQueue>,
        dead: Arc<dyn DeadJobRepository>,
        catalog: Arc<JobCatalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            queue,
            dead,
            catalog,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        let id = JobId::from_uuid(id);
        let job = self.dead.find(id).await?;
        let (request, read) = match &job {
            Some(job) => (
                on_dead_job(RETRY_DEAD_JOB, job),
                Some(on_dead_job(GET_DEAD_JOB, job)),
            ),
            None => (RETRY_DEAD_JOB.on(authorization::dead_job(id)), None),
        };
        self.authorizer
            .authorize_or_hide_unless_readable(
                actor,
                &request,
                read.as_ref(),
                JobsError::NotFound.into(),
            )
            .await?;
        let job = job.ok_or(JobsError::NotFound)?;
        if self.catalog.find(job.kind()).is_none() {
            return Err(JobsError::KindNotDeclared(job.kind().to_owned()).into());
        }
        // Queued before it stops being dead: if forgetting it fails, it is
        // shown as dead while it runs, but it is never lost.
        let now = self.clock.now();
        self.queue.push(&QueuedJob::retry_dead(&job, now)).await?;
        // Only this death is forgotten: a worker may already have run the
        // job again, and kept it as dead again, which must stay. The retry
        // is recorded either way, since the job is queued again.
        let change = Change::new(
            actor,
            RETRY_DEAD_JOB,
            authorization::dead_job(job.id()),
            now,
        );
        self.dead.forget_retried(&job, &change).await?;
        change.trace();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        Author,
        testing::{FakeAuthorizer, TracedChanges},
    };

    use super::*;
    use crate::testing::{Jobs, at, kill};

    #[tokio::test]
    async fn the_job_runs_again_with_all_its_tries_ahead_of_it() {
        let jobs = Jobs::new();
        let id = kill(&jobs, at(0)).await;

        let admin = Uuid::now_v7();
        let traced = TracedChanges::start();

        jobs.at(at(60))
            .retry_dead_job
            .execute(&Actor::user(admin), id)
            .await
            .unwrap();

        assert!(jobs.dead_jobs().await.is_empty());
        let [record] = jobs.records().await.try_into().expect("one record");
        assert_eq!(
            (
                record.by,
                record.action.as_str(),
                record.resource,
                record.at,
                record.related,
                record.principal,
            ),
            (
                Author::User(admin),
                "jobs:RetryDeadJob",
                format!("urn:bento::jobs:dead-job/{id}"),
                at(60),
                None,
                None,
            ),
            "who retried it, and when"
        );
        assert_eq!(traced.actions(), ["jobs:RetryDeadJob"], "and logged");
        let claims = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();
        let job = claims[0].job();
        assert_eq!((job.id(), job.attempt(), job.enqueued_at()), (id, 1, at(0)));
        assert_eq!(
            jobs.authorizer.asked()[0].resource(),
            format!("urn:bento::jobs:dead-job/{id}")
        );
    }

    #[tokio::test]
    async fn readers_are_refused_and_others_are_told_it_does_not_exist() {
        let readers = Jobs::with(FakeAuthorizer::allowing(|_, request| {
            request.action().name() == "jobs:GetDeadJob"
        }));
        let id = kill(&readers, at(0)).await;
        let strangers = Jobs::with(FakeAuthorizer::deny_all());
        let other = kill(&strangers, at(0)).await;
        let someone = Actor::user(Uuid::now_v7());

        let refused = readers
            .at(at(1))
            .retry_dead_job
            .execute(&someone, id)
            .await
            .unwrap_err();
        let hidden = strangers
            .at(at(1))
            .retry_dead_job
            .execute(&someone, other)
            .await
            .unwrap_err();

        assert_eq!(refused.code(), "authorization.denied");
        assert_eq!(hidden.code(), "jobs.not_found");
        assert_eq!(readers.dead_jobs().await.len(), 1, "still dead");
        assert!(readers.records().await.is_empty());
        assert!(strangers.records().await.is_empty());
    }

    #[tokio::test]
    async fn a_job_of_a_kind_no_module_declares_any_more_stays_dead() {
        let jobs = Jobs::new();
        let id = kill(&jobs, at(0)).await;
        // A deploy that no longer declares `files:DeleteContent`.
        let retry = crate::JobsUseCases::new(
            jobs.authorizer.clone(),
            jobs.queue.clone(),
            jobs.dead.clone(),
            jobs.dead.clone(),
            JobCatalog::new([crate::testing::SEND_RECEIPT]).unwrap(),
            Arc::new(kernel::FixedClock(at(60))),
            chrono::TimeDelta::days(90),
        )
        .retry_dead_job;

        let err = retry
            .execute(&Actor::user(Uuid::now_v7()), id)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "jobs.kind_not_declared");
        assert_eq!(err.kind(), kernel::ErrorKind::Conflict);
        assert_eq!(jobs.dead_jobs().await.len(), 1, "still dead");
        assert!(jobs.records().await.is_empty());
        assert!(
            jobs.at(at(60))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
