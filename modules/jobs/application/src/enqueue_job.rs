use std::sync::Arc;

use jobs_domain::{
    JobCatalog, JobId, JobQueue, JobsError, MAX_PAYLOAD_BYTES, QUEUING_HOLD, QueuedJob, UniqueKey,
    UniqueKeys, key_expiry,
};
use kernel::{AppError, Clock, NewJob, Timestamp};
use uuid::Uuid;

/// What became of a job that was to be queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Enqueued {
    /// It is queued, under this id.
    New(Uuid),
    /// It is not: this one, with the same unique key, waits or runs.
    Held(Uuid),
}

impl Enqueued {
    /// The job that waits or runs now.
    pub fn id(self) -> Uuid {
        match self {
            Self::New(id) | Self::Held(id) => id,
        }
    }
}

/// Queues a job that a module asks for: the jobs module's side of
/// `kernel::Jobs`, which `framework` implements with it.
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
    /// A job unique by a key takes the key first. While another job of its
    /// kind holds the key, this queues nothing and returns that job's id. It
    /// first waits to see that job queued, and fails after a few seconds if
    /// it is not: the id it returns is always that of a job that was queued.
    ///
    /// The key is taken for [`QUEUING_HOLD`], and kept until its
    /// [`key_expiry`] once the job is queued. If queuing fails, the key is
    /// released again, unless a worker has claimed the job meanwhile: the
    /// queue took it, then. If this is dropped before it ends, nothing releases
    /// the key: `framework` runs it in a task of its own, so that a request
    /// that ends early does not drop it.
    pub async fn execute(&self, job: NewJob, trace: Option<String>) -> Result<Uuid, AppError> {
        Ok(self.execute_and_tell(job, trace).await?.id())
    }

    /// As [`execute`](Self::execute), and says whether the id is that of
    /// `job`, or of another that holds its key.
    pub async fn execute_and_tell(
        &self,
        job: NewJob,
        trace: Option<String>,
    ) -> Result<Enqueued, AppError> {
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
        let key = job.unique_key().map(|key| match job.tenant() {
            Some(tenant) => UniqueKey::in_tenant(tenant, key),
            None => UniqueKey::of(key),
        });
        let queued = QueuedJob::new(
            id,
            kind,
            job.payload(),
            job.run_at().unwrap_or(now),
            now,
            trace,
        )
        .with_unique_key(key)
        .in_tenant(job.tenant());
        let Some(key) = key else {
            // A new id, so the queue adds it: no job there has that id.
            self.queue.push(&queued).await?;
            return Ok(Enqueued::New(id.as_uuid()));
        };
        let holder = self
            .keys
            .take(kind, key, id, now, now + QUEUING_HOLD)
            .await?;
        if holder != id {
            tracing::debug!(
                job.id = %holder,
                job.kind = kind,
                "a job with the same key waits or runs; nothing queued"
            );
            return Ok(Enqueued::Held(holder.as_uuid()));
        }
        if let Err(err) = self.queue.push(&queued).await {
            if let Err(err) = self.keys.give_up(kind, key, id).await {
                tracing::warn!(
                    error = ?err,
                    job.id = %id,
                    job.kind = kind,
                    "{KEY_NOT_RELEASED}"
                );
            }
            return Err(err);
        }
        refresh(&*self.keys, [&queued], queued.run_at()).await;
        Ok(Enqueued::New(id.as_uuid()))
    }
}

const KEY_NOT_RELEASED: &str = "could not release a job's unique key; it is tried again for a few \
                                minutes, and until it is released or expires, a job with the same \
                                key is not queued";

/// Frees the keys of those of `jobs` that hold one, once these jobs have
/// left the queue, with one call to the store of keys. A failure is logged for
/// each: the store goes on trying for a few minutes, and a key frees itself
/// when it expires.
pub(crate) async fn release<'a>(
    keys: &dyn UniqueKeys,
    jobs: impl IntoIterator<Item = &'a QueuedJob>,
) {
    let held = held_by(jobs);
    if held.is_empty() {
        return;
    }
    let Err(err) = keys.release(&held).await else {
        return;
    };
    for (kind, _, id) in held {
        tracing::warn!(error = ?err, job.id = %id, job.kind = kind, "{KEY_NOT_RELEASED}");
    }
}

/// Keeps the keys of those of `jobs` that hold one until the [`key_expiry`]
/// of `due`, when these jobs are next due, with one call to the store of
/// keys. A failure is logged for each: the store goes on trying for a few
/// minutes, and if that fails too, its key may expire while the job waits or
/// runs, and a dispatch queue another.
pub(crate) async fn refresh<'a>(
    keys: &dyn UniqueKeys,
    jobs: impl IntoIterator<Item = &'a QueuedJob>,
    due: Timestamp,
) {
    let held = held_by(jobs);
    if held.is_empty() {
        return;
    }
    let Err(err) = keys.refresh(&held, key_expiry(due)).await else {
        return;
    };
    for (kind, _, id) in held {
        tracing::warn!(
            error = ?err,
            job.id = %id,
            job.kind = kind,
            "could not keep a job's unique key; it is tried again for a few minutes, and once \
             the key expires, a job with the same key can be queued beside it"
        );
    }
}

/// The keys that `jobs` hold, each with its kind and its job.
fn held_by<'a>(jobs: impl IntoIterator<Item = &'a QueuedJob>) -> Vec<(&'a str, UniqueKey, JobId)> {
    jobs.into_iter()
        .filter_map(|job| Some((job.kind(), job.unique_key()?, job.id())))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{error::Error as _, time::Duration};

    use jobs_domain::KEY_HOLD;
    use kernel::{ErrorKind, TenantId, TimeDelta};

    use super::*;
    use crate::testing::{DELETE_CONTENT, Jobs, LosesAnswers, at, internal};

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

    /// What two tenants call the same, each means for itself.
    #[tokio::test]
    async fn a_key_holds_back_the_jobs_of_its_own_tenant_alone() {
        let jobs = Jobs::new();
        let (acme, globex) = (TenantId::generate(), TenantId::generate());
        let whose = [Some(acme), Some(globex), None];
        let dispatch = async |tenant: Option<TenantId>| {
            let job = unique("files/1");
            let job = tenant.map_or(job.clone(), |tenant| job.in_tenant(tenant));
            let enqueue = jobs.at(at(0)).enqueue_job;
            enqueue.execute(job, None).await.unwrap()
        };

        let mut first = Vec::new();
        for tenant in whose {
            first.push((dispatch(tenant).await, tenant));
        }
        for (id, tenant) in &first {
            assert_eq!(dispatch(*tenant).await, *id, "held in {tenant:?}");
        }

        let claimed = jobs.at(at(1)).claim_jobs.execute(10).await.unwrap();
        let mut ran: Vec<_> = claimed
            .iter()
            .map(|claim| (claim.job().id(), claim.job().tenant()))
            .collect();
        ran.sort_unstable();
        first.sort_unstable();
        assert_eq!(ran, first, "each once, for its own");
    }

    /// A queue that takes no job: each call fails, once this long has
    /// passed.
    struct Broken(Duration);

    impl Broken {
        async fn answer<T>(&self) -> Result<T, AppError> {
            tokio::time::sleep(self.0).await;
            Err(internal("the queue did not answer"))
        }
    }

    #[async_trait::async_trait]
    impl JobQueue for Broken {
        async fn push(&self, _: &QueuedJob) -> Result<bool, AppError> {
            self.answer().await
        }

        async fn claim(
            &self,
            _: kernel::Timestamp,
            _: kernel::Timestamp,
            _: u32,
        ) -> Result<Vec<jobs_domain::ClaimedJob>, AppError> {
            self.answer().await
        }

        async fn complete(&self, _: &jobs_domain::ClaimedJob) -> Result<bool, AppError> {
            self.answer().await
        }

        async fn retry(
            &self,
            _: &jobs_domain::ClaimedJob,
            _: kernel::Timestamp,
            _: &str,
        ) -> Result<(), AppError> {
            self.answer().await
        }

        async fn pass_over(
            &self,
            _: &jobs_domain::ClaimedJob,
            _: kernel::Timestamp,
            _: Option<kernel::Timestamp>,
        ) -> Result<(), AppError> {
            self.answer().await
        }

        async fn backlog(&self, _: kernel::Timestamp) -> Result<jobs_domain::Backlog, AppError> {
            self.answer().await
        }
    }

    /// Queues to a [`Broken`] queue that takes `answers_after` to fail, with
    /// the clock at 0 and `jobs`' keys.
    fn broken(jobs: &Jobs, answers_after: Duration) -> EnqueueJob {
        EnqueueJob::new(
            Arc::new(Broken(answers_after)),
            jobs.keys.clone(),
            Arc::new(JobCatalog::new([DELETE_CONTENT]).unwrap()),
            Arc::new(kernel::FixedClock(at(0))),
        )
    }

    #[tokio::test]
    async fn a_dispatch_that_fails_to_queue_frees_the_key_it_took() {
        let jobs = Jobs::new();
        let down = broken(&jobs, Duration::ZERO);

        let err = down.execute(unique("files/1"), None).await.unwrap_err();
        let id = dispatch(&jobs, at(1), "files/1").await;

        assert_eq!(err.kind(), ErrorKind::Internal);
        let claimed = jobs.at(at(1)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(claimed[0].job().id(), id, "queued: the key was free");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dispatch_that_fails_leaves_the_key_to_its_job_if_a_worker_has_it() {
        let jobs = Jobs::new();
        let deaf = EnqueueJob::new(
            Arc::new(LosesAnswers(jobs.queue.clone())),
            jobs.keys.clone(),
            Arc::new(JobCatalog::new([DELETE_CONTENT]).unwrap()),
            Arc::new(kernel::FixedClock(at(0))),
        );
        let claim = async {
            tokio::time::sleep(Duration::from_millis(1)).await;
            jobs.at(at(0)).claim_jobs.execute(10).await.unwrap()
        };

        let (queued, claims) = tokio::join!(deaf.execute(unique("files/1"), None), claim);

        assert_eq!(queued.unwrap_err().kind(), ErrorKind::Internal);
        let second = dispatch(&jobs, at(1), "files/1").await;
        assert_eq!(second, claims[0].job().id(), "it goes on");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dispatch_waits_for_one_that_queues_the_same_job_and_queues_it_if_that_fails() {
        let jobs = Jobs::new();
        let slow = broken(&jobs, Duration::from_secs(1));

        let (first, second) = tokio::join!(
            slow.execute(unique("files/1"), None),
            dispatch(&jobs, at(0), "files/1"),
        );

        assert_eq!(first.unwrap_err().kind(), ErrorKind::Internal);
        let claimed = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(claimed.len(), 1, "the second queued a job");
        assert_eq!(claimed[0].job().id(), second);
    }

    /// Its id would say that the work is queued, which it may never be.
    #[tokio::test(start_paused = true)]
    async fn a_dispatch_is_not_given_the_id_of_a_job_that_is_still_being_queued() {
        let jobs = Jobs::new();
        let slower = broken(&jobs, Duration::from_secs(10));
        let working = jobs.at(at(0)).enqueue_job;

        let (_, second) = tokio::join!(
            slower.execute(unique("files/1"), None),
            working.execute(unique("files/1"), None),
        );

        let err = second.unwrap_err();
        let source = err.source().map(ToString::to_string).unwrap_or_default();
        assert!(source.ends_with("still being queued after 5s"), "{source}");
        let queued = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        assert!(queued.is_empty(), "{queued:?}");
    }

    /// Nothing is left to free the key of a dispatch that is dropped, as
    /// when its instance stops, so it must not hold back the next dispatches
    /// for long.
    #[tokio::test]
    async fn a_dispatch_cut_short_before_it_queues_its_job_holds_the_key_a_minute_at_most() {
        let jobs = Jobs::new();
        let stuck = broken(&jobs, Duration::from_secs(3_600));
        let tomorrow = unique("files/1").at(at(86_400));

        let cut_short =
            tokio::time::timeout(Duration::from_millis(10), stuck.execute(tomorrow, None)).await;
        assert!(cut_short.is_err(), "dropped while it queues the job");
        let id = dispatch(&jobs, at(60), "files/1").await;

        let claimed = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(claimed.len(), 1, "queued: the key was free");
        assert_eq!(claimed[0].job().id(), id);
    }

    #[tokio::test]
    async fn a_job_for_later_keeps_its_key_until_an_hour_after_its_time() {
        let jobs = Jobs::new();
        let due = at(86_400);
        let first = jobs
            .at(at(0))
            .enqueue_job
            .execute(unique("files/1").at(due), None)
            .await
            .unwrap();
        let hold = due + KEY_HOLD;

        let held = dispatch(&jobs, hold - TimeDelta::seconds(1), "files/1").await;
        let free = dispatch(&jobs, hold, "files/1").await;

        assert_eq!(held, first, "it still waits for a worker");
        assert_ne!(free, first);
    }

    /// It is due from now, as when a scheduler catches up on what it missed.
    #[tokio::test]
    async fn a_job_whose_time_has_passed_keeps_its_key_for_an_hour_from_now() {
        let jobs = Jobs::new();
        let now = at(86_400);
        let first = jobs
            .at(now)
            .enqueue_job
            .execute(unique("files/1").at(at(0)), None)
            .await
            .unwrap();

        let held = dispatch(&jobs, now + KEY_HOLD - TimeDelta::seconds(1), "files/1").await;
        let free = dispatch(&jobs, now + KEY_HOLD, "files/1").await;

        assert_eq!(held, first, "it still waits for a worker");
        assert_ne!(free, first);
    }

    /// A module may take a job's time from a request.
    #[tokio::test]
    async fn a_job_for_the_last_moment_there_is_can_be_unique() {
        let jobs = Jobs::new();
        let never = || unique("files/1").at(kernel::Timestamp::MAX);

        let first = jobs.at(at(0)).enqueue_job.execute(never(), None).await;
        let second = jobs.at(at(1)).enqueue_job.execute(never(), None).await;

        assert_eq!(second.unwrap(), first.unwrap());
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
