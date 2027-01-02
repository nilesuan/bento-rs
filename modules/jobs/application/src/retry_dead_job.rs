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
/// and stays dead. One of a module that this process runs without is queued,
/// for a worker that has the module. A job that the queue still holds,
/// because the worker that killed it has yet to take it out, or an earlier
/// retry queued it, stays dead too: it fails with `jobs.still_queued` (409),
/// and nothing is forgotten or recorded.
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
        if !self.catalog.declares(job.kind()) {
            return Err(JobsError::KindNotDeclared(job.kind().to_owned()).into());
        }
        // Queued before it stops being dead: if forgetting it fails, it is
        // shown as dead while it runs, but it is never lost. A queue that
        // still holds the job adds nothing: the worker that killed it may be
        // about to take it out, so it stays dead.
        let now = self.clock.now();
        if !self.queue.push(&QueuedJob::retry_dead(&job, now)).await? {
            return Err(JobsError::StillQueued.into());
        }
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
    use std::sync::Mutex;

    use async_trait::async_trait;
    use jobs_domain::{Backlog, ClaimedJob};
    use jobs_infrastructure::InMemoryJobQueue;
    use kernel::{
        Author, FixedClock, Timestamp,
        testing::{FakeAuthorizer, TracedChanges},
    };

    use super::*;
    use crate::{
        FinishJob, Outcome,
        testing::{DELETE_CONTENT, Jobs, SEND_RECEIPT, at, enqueue, kill},
    };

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

    /// A queue on which an admin retries the job just as its worker takes
    /// it out: after the worker has kept it as a dead job. It keeps what the
    /// retry answered.
    struct RetriedWhileBuried {
        queue: Arc<InMemoryJobQueue>,
        retry: RetryDeadJob,
        admin: Uuid,
        id: Uuid,
        answer: Mutex<Option<Result<(), AppError>>>,
    }

    #[async_trait]
    impl JobQueue for RetriedWhileBuried {
        async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
            self.queue.push(job).await
        }

        async fn claim(
            &self,
            now: Timestamp,
            lease_until: Timestamp,
            limit: u32,
        ) -> Result<Vec<ClaimedJob>, AppError> {
            self.queue.claim(now, lease_until, limit).await
        }

        async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
            let answer = self.retry.execute(&Actor::user(self.admin), self.id).await;
            *self.answer.lock().expect("the answer") = Some(answer);
            self.queue.complete(job).await
        }

        async fn retry(
            &self,
            job: &ClaimedJob,
            run_at: Timestamp,
            error: &str,
        ) -> Result<(), AppError> {
            self.queue.retry(job, run_at, error).await
        }

        async fn pass_over(
            &self,
            job: &ClaimedJob,
            run_at: Timestamp,
            since: Option<Timestamp>,
        ) -> Result<(), AppError> {
            self.queue.pass_over(job, run_at, since).await
        }

        async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError> {
            self.queue.backlog(now).await
        }
    }

    /// A worker keeps a dead job before it takes the job out of the queue,
    /// so an admin can retry it in between, while the queue still holds it.
    /// That retry changes nothing, and one made once the job is out runs it.
    #[tokio::test]
    async fn a_retry_while_the_queue_still_holds_the_job_changes_nothing() {
        let jobs = Jobs::new();
        let id = enqueue(&jobs, at(0)).await;
        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        let admin = Uuid::now_v7();
        let queue = Arc::new(RetriedWhileBuried {
            queue: jobs.queue.clone(),
            retry: jobs.at(at(1)).retry_dead_job,
            admin,
            id,
            answer: Mutex::default(),
        });
        let gone = AppError::not_found("files.not_found", "no file has that id");

        let outcome = FinishJob::new(
            queue.clone(),
            jobs.dead.clone(),
            jobs.keys.clone(),
            jobs.at(at(1)).catalog,
            Arc::new(FixedClock(at(1))),
        )
        .execute(&claims[0], Err(gone))
        .await
        .unwrap();

        assert_eq!(outcome, Outcome::Dead);
        let refused = queue.answer.lock().unwrap().take().expect("retried");
        let refused = refused.unwrap_err();
        assert_eq!(
            (refused.code(), refused.kind()),
            ("jobs.still_queued", kernel::ErrorKind::Conflict)
        );
        assert_eq!(jobs.dead_jobs().await.len(), 1, "still dead");
        assert!(jobs.records().await.is_empty(), "no retry recorded");

        jobs.at(at(2))
            .retry_dead_job
            .execute(&Actor::user(admin), id)
            .await
            .unwrap();

        let again = jobs.at(at(2)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(
            again
                .iter()
                .map(|claim| (claim.job().id(), claim.job().attempt()))
                .collect::<Vec<_>>(),
            [(id, 1)],
            "queued, with all its tries ahead of it"
        );
        assert!(jobs.dead_jobs().await.is_empty());
        let [record] = jobs.records().await.try_into().expect("one record");
        assert_eq!(record.by, Author::User(admin), "that retry is recorded");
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

    /// The retry of a process whose modules declare `catalog`.
    fn retry_with(jobs: &Jobs, catalog: JobCatalog) -> RetryDeadJob {
        let use_cases = crate::JobsUseCases::new(
            jobs.authorizer.clone(),
            jobs.queue.clone(),
            jobs.dead.clone(),
            jobs.dead.clone(),
            jobs.keys.clone(),
            jobs.schedules.clone(),
            catalog,
            Arc::new(kernel::FixedClock(at(60))),
            kernel::TimeDelta::days(90),
        );
        use_cases.retry_dead_job
    }

    /// Another process may run it. An admin who was told that no module
    /// declares it would delete the job, which may be all that is left to
    /// erase a user.
    #[tokio::test]
    async fn a_job_of_a_module_that_only_another_process_runs_is_queued_for_that_one() {
        let jobs = Jobs::new();
        let id = kill(&jobs, at(0)).await;
        let catalog = JobCatalog::new([DELETE_CONTENT, SEND_RECEIPT]).unwrap();
        let without = retry_with(&jobs, catalog.without([DELETE_CONTENT]));

        let admin = Actor::user(Uuid::now_v7());
        without.execute(&admin, id).await.unwrap();

        assert!(jobs.dead_jobs().await.is_empty());
        let queued = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(queued.len(), 1, "a worker that has the module takes it");
    }

    #[tokio::test]
    async fn a_job_of_a_kind_no_module_declares_any_more_stays_dead() {
        let jobs = Jobs::new();
        let id = kill(&jobs, at(0)).await;
        // A deploy that no longer declares `files:DeleteContent`.
        let deploy = JobCatalog::new([SEND_RECEIPT]).unwrap();
        let retry = retry_with(&jobs, deploy);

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
