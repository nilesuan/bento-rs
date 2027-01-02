//! Jobs use cases, one file each. [`EnqueueJob`] is the jobs module's side
//! of `kernel::Jobs`, and [`QueueScheduledJob`] queues the jobs of the
//! modules' `kernel::Schedule`s. [`ClaimJobs`], [`TakeTurn`] and
//! [`FinishJob`] are what the server's worker runs each try with.
//! [`MeasureBacklog`], [`CountDeadJobs`] and [`MeasureSchedules`] are what its
//! metrics read. [`ReceiveWebhook`] takes what other systems send,
//! and [`EnqueueOnce`] queues the job of each delivery once. The rest is what
//! admins do with dead jobs, and [`DeleteOldDeadJobs`] and
//! [`DeleteExpiredKeys`], which `framework` runs to forget the dead jobs that
//! no admin acted on, and the keys that no job holds any more. What admins did
//! is recorded, for the audit module.

mod change_records;
mod claim_jobs;
mod count_dead_jobs;
mod delete_dead_job;
mod delete_expired_keys;
mod delete_old_dead_jobs;
mod enqueue_job;
mod enqueue_once;
mod finish_job;
mod get_dead_job;
mod list_dead_jobs;
mod measure_backlog;
mod measure_schedules;
mod queue_scheduled_job;
mod receive_webhook;
mod retry_dead_job;
mod take_turn;
mod view;

use std::sync::Arc;

use jobs_domain::{ChangeLog, DeadJobRepository, JobCatalog, JobQueue, Schedules, UniqueKeys};
use kernel::{Authorizer, ChangeRecords, Clock, FeatureFlags, TimeDelta};

use crate::change_records::Records;

pub use claim_jobs::{Claim, ClaimJobs, LEASE_GRACE};
pub use count_dead_jobs::CountDeadJobs;
pub use delete_dead_job::DeleteDeadJob;
pub use delete_expired_keys::DeleteExpiredKeys;
pub use delete_old_dead_jobs::DeleteOldDeadJobs;
pub use enqueue_job::{EnqueueJob, Enqueued};
pub use enqueue_once::EnqueueOnce;
pub use finish_job::{FinishJob, NO_TURN_WHILE_OFF, Outcome};
pub use get_dead_job::GetDeadJob;
/// What [`ReceiveWebhook`] answers.
pub use jobs_domain::Received;
pub use list_dead_jobs::ListDeadJobs;
pub use measure_backlog::MeasureBacklog;
pub use measure_schedules::MeasureSchedules;
pub use queue_scheduled_job::{Looked, Progress, QueueScheduledJob};
pub use receive_webhook::ReceiveWebhook;
pub use retry_dead_job::RetryDeadJob;
pub use take_turn::{ASK_AGAIN_AFTER, TakeTurn, Tried};
pub use view::DeadJobView;

/// Every jobs use case, cloned into each transport (REST, GraphQL), and
/// into the server's worker and its metrics.
#[derive(Clone)]
pub struct JobsUseCases {
    pub enqueue_job: EnqueueJob,
    pub enqueue_once: EnqueueOnce,
    pub claim_jobs: ClaimJobs,
    pub take_turn: TakeTurn,
    pub finish_job: FinishJob,
    pub list_dead_jobs: ListDeadJobs,
    pub get_dead_job: GetDeadJob,
    pub retry_dead_job: RetryDeadJob,
    pub delete_dead_job: DeleteDeadJob,
    pub delete_old_dead_jobs: DeleteOldDeadJobs,
    pub delete_expired_keys: DeleteExpiredKeys,
    pub measure_backlog: MeasureBacklog,
    pub count_dead_jobs: CountDeadJobs,
    pub measure_schedules: MeasureSchedules,
    /// Every kind of job the modules declare.
    pub catalog: Arc<JobCatalog>,
    changes: Arc<dyn ChangeLog>,
    schedules: Arc<dyn Schedules>,
    clock: Arc<dyn Clock>,
}

impl JobsUseCases {
    /// `authorizer` decides what each caller may do with dead jobs: the
    /// access module's, in the server. `queue` is where jobs wait, and
    /// `dead` where those that die are kept, which may be another store.
    /// `changes` reads the records that `dead` saves when an admin retries
    /// or deletes one. `keys` holds the keys of the jobs unique by one, and
    /// `schedules` how far each schedule has come, whatever the queue.
    /// `catalog` holds every kind of job the modules declare, and
    /// `dead_retention` is how long a dead job waits for an admin before it is
    /// forgotten.
    #[allow(clippy::too_many_arguments)] // one argument per store, then the settings
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        queue: Arc<dyn JobQueue>,
        dead: Arc<dyn DeadJobRepository>,
        changes: Arc<dyn ChangeLog>,
        keys: Arc<dyn UniqueKeys>,
        schedules: Arc<dyn Schedules>,
        catalog: JobCatalog,
        clock: Arc<dyn Clock>,
        dead_retention: TimeDelta,
    ) -> Self {
        let catalog = Arc::new(catalog);
        let enqueue_job =
            EnqueueJob::new(queue.clone(), keys.clone(), catalog.clone(), clock.clone());
        Self {
            enqueue_once: EnqueueOnce::new(
                enqueue_job.clone(),
                keys.clone(),
                dead.clone(),
                clock.clone(),
            ),
            enqueue_job,
            claim_jobs: ClaimJobs::new(
                queue.clone(),
                dead.clone(),
                keys.clone(),
                catalog.clone(),
                clock.clone(),
            ),
            take_turn: TakeTurn::new(schedules.clone(), catalog.clone(), clock.clone()),
            finish_job: FinishJob::new(
                queue.clone(),
                dead.clone(),
                keys.clone(),
                catalog.clone(),
                clock.clone(),
            ),
            delete_expired_keys: DeleteExpiredKeys::new(keys, clock.clone()),
            measure_backlog: MeasureBacklog::new(queue.clone(), clock.clone()),
            count_dead_jobs: CountDeadJobs::new(dead.clone()),
            measure_schedules: MeasureSchedules::new(schedules.clone(), clock.clone()),
            list_dead_jobs: ListDeadJobs::new(authorizer.clone(), dead.clone()),
            get_dead_job: GetDeadJob::new(authorizer.clone(), dead.clone()),
            retry_dead_job: RetryDeadJob::new(
                authorizer.clone(),
                queue,
                dead.clone(),
                catalog.clone(),
                clock.clone(),
            ),
            delete_dead_job: DeleteDeadJob::new(authorizer, dead.clone(), clock.clone()),
            delete_old_dead_jobs: DeleteOldDeadJobs::new(
                dead,
                &catalog,
                clock.clone(),
                dead_retention,
            ),
            catalog,
            changes,
            schedules,
            clock,
        }
    }

    /// Queues the jobs of the modules' schedules, where `features` says that
    /// the feature of each is on. It claims their times as one instance:
    /// a process makes one, and keeps it.
    pub fn queue_scheduled_job(&self, features: Arc<dyn FeatureFlags>) -> QueueScheduledJob {
        QueueScheduledJob::new(self.schedules.clone(), features, self.clock.clone())
    }

    /// The records of what admins did with dead jobs: `framework` gives them
    /// to the audit module, for admins' one list of changes (ADR 0047).
    pub fn change_records(&self) -> Arc<dyn ChangeRecords> {
        Arc::new(Records(self.changes.clone()))
    }
}

/// Test doubles shared by the use-case tests. Authorization is faked with
/// `kernel::testing::FakeAuthorizer`: these tests check which question a
/// use case asks and what it does with each answer. What the real policies
/// allow is tested end to end, in `server/tests/api/`.
#[cfg(test)]
mod testing {
    use std::{
        io,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use async_trait::async_trait;
    use jobs_domain::{
        Backlog, ChangeLog, ClaimedJob, DeadJob, DeadJobRepository, JobCatalog, JobId, JobQueue,
        QueuedJob, Run, Schedules, TimeClaim, Turn,
    };
    use jobs_infrastructure::{
        InMemoryDeadJobRepository, InMemoryJobQueue, InMemorySchedules, InMemoryUniqueKeys,
    };
    use kernel::{
        Actor, AppError, Change, ChangeFilter, FixedClock, JobKind, NewJob, Page, PageRequest,
        Schedule, TimeDelta, Timestamp, When,
        testing::{FakeAuthorizer, TracedErrors},
    };
    use uuid::Uuid;

    use crate::{DeadJobView, JobsUseCases};

    /// Tried twice at most.
    pub const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent").with_max_attempts(2);
    /// The slowest kind: five minutes a try.
    pub const SEND_RECEIPT: JobKind =
        JobKind::new("orders:SendReceipt").with_timeout(Duration::from_secs(300));
    /// One whose dead jobs wait for an admin however long that takes.
    pub const ERASE_USER_DATA: JobKind = JobKind::new("users:EraseUserData").never_swept();
    /// One that runs on a schedule, tried twice at most.
    pub const SEND_SUMMARY: JobKind = JobKind::new("orders:SendSummary").with_max_attempts(2);
    pub const EACH_QUARTER: Schedule = Schedule::always(SEND_SUMMARY, When::every_minutes(15));
    const KINDS: [JobKind; 4] = [DELETE_CONTENT, SEND_RECEIPT, ERASE_USER_DATA, SEND_SUMMARY];

    pub fn at(seconds: i64) -> Timestamp {
        Timestamp::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    pub fn internal(why: &str) -> AppError {
        AppError::internal(why.to_owned())
    }

    /// One queue and one store of dead jobs, and the use cases on them at
    /// any moment.
    pub struct Jobs {
        pub queue: Arc<InMemoryJobQueue>,
        pub dead: Arc<InMemoryDeadJobRepository>,
        pub keys: Arc<InMemoryUniqueKeys>,
        pub schedules: Arc<InMemorySchedules>,
        pub authorizer: Arc<FakeAuthorizer>,
    }

    impl Jobs {
        pub fn new() -> Self {
            Self::with(FakeAuthorizer::allow_all())
        }

        pub fn with(authorizer: FakeAuthorizer) -> Self {
            Self {
                queue: Arc::default(),
                dead: Arc::default(),
                keys: Arc::default(),
                schedules: Arc::default(),
                authorizer: Arc::new(authorizer),
            }
        }

        /// The use cases, with the clock at `now`.
        pub fn at(&self, now: Timestamp) -> JobsUseCases {
            self.with_kinds(now, &KINDS)
        }

        /// The use cases of a release that also knows `kind`, such as a
        /// newer one, with the clock at `now`.
        pub fn knowing(&self, now: Timestamp, kind: JobKind) -> JobsUseCases {
            self.with_kinds(now, &[&KINDS[..], &[kind]].concat())
        }

        fn with_kinds(&self, now: Timestamp, kinds: &[JobKind]) -> JobsUseCases {
            JobsUseCases::new(
                self.authorizer.clone(),
                self.queue.clone(),
                self.dead.clone(),
                self.dead.clone(),
                self.keys.clone(),
                self.schedules.clone(),
                JobCatalog::new(kinds.iter().copied())
                    .unwrap()
                    .with_schedules([EACH_QUARTER]),
                Arc::new(FixedClock(now)),
                TimeDelta::days(90),
            )
        }

        /// Every record of what admins did with dead jobs.
        pub async fn records(&self) -> Vec<Change> {
            ChangeLog::list(
                &*self.dead,
                &ChangeFilter::default(),
                PageRequest::first(100).unwrap(),
            )
            .await
            .unwrap()
            .into_items()
        }

        /// Every dead job, as the system sees them.
        pub async fn dead_jobs(&self) -> Vec<DeadJobView> {
            self.at(at(0))
                .list_dead_jobs
                .execute(&Actor::system(), None, PageRequest::default())
                .await
                .unwrap()
                .into_items()
        }
    }

    /// A queue that takes no job: each call fails, once this long has
    /// passed.
    pub struct Broken(pub Duration);

    impl Broken {
        async fn answer<T>(&self) -> Result<T, AppError> {
            tokio::time::sleep(self.0).await;
            Err(internal("the queue did not answer"))
        }
    }

    #[async_trait]
    impl JobQueue for Broken {
        async fn push(&self, _: &QueuedJob) -> Result<bool, AppError> {
            self.answer().await
        }

        async fn claim(
            &self,
            _: Timestamp,
            _: Timestamp,
            _: u32,
        ) -> Result<Vec<ClaimedJob>, AppError> {
            self.answer().await
        }

        async fn complete(&self, _: &ClaimedJob) -> Result<bool, AppError> {
            self.answer().await
        }

        async fn retry(&self, _: &ClaimedJob, _: Timestamp, _: &str) -> Result<(), AppError> {
            self.answer().await
        }

        async fn pass_over(
            &self,
            _: &ClaimedJob,
            _: Timestamp,
            _: Option<Timestamp>,
        ) -> Result<(), AppError> {
            self.answer().await
        }

        async fn backlog(&self, _: Timestamp) -> Result<Backlog, AppError> {
            self.answer().await
        }
    }

    /// What this thread logs from `WARN` up while it is held, a line for
    /// each event.
    pub struct Log {
        written: Arc<Mutex<Vec<u8>>>,
        _default: tracing::subscriber::DefaultGuard,
    }

    impl Log {
        pub fn start() -> Self {
            // The test binary's own subscriber first. While tracing knows of
            // one only, it asks that one alone whether to log an event that a
            // thread reaches first, and keeps the answer, which a test beside
            // this one could make a no.
            drop(TracedErrors::start());
            let written = Arc::<Mutex<Vec<u8>>>::default();
            let writer = written.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_ansi(false)
                .with_max_level(tracing::Level::WARN)
                .with_writer(move || Writer(writer.clone()))
                .finish();
            Self {
                written,
                _default: tracing::subscriber::set_default(subscriber),
            }
        }

        pub fn lines(&self) -> Vec<String> {
            let written = self.written.lock().unwrap();
            let lines = str::from_utf8(&written).unwrap().lines();
            lines.map(str::to_owned).collect()
        }
    }

    struct Writer(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A queue that does what it is told, and whose answer to each change is
    /// lost: its caller hears of a failure a second later.
    pub struct LosesAnswers(pub Arc<InMemoryJobQueue>);

    impl LosesAnswers {
        async fn lose<T, U>(&self, answer: Result<T, AppError>) -> Result<U, AppError> {
            answer.expect("the change itself works");
            tokio::time::sleep(Duration::from_secs(1)).await;
            Err(internal("the queue did not answer"))
        }
    }

    #[async_trait]
    impl JobQueue for LosesAnswers {
        async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
            self.lose(self.0.push(job).await).await
        }

        async fn claim(
            &self,
            now: Timestamp,
            lease_until: Timestamp,
            limit: u32,
        ) -> Result<Vec<ClaimedJob>, AppError> {
            self.0.claim(now, lease_until, limit).await
        }

        async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
            self.lose(self.0.complete(job).await).await
        }

        async fn retry(
            &self,
            job: &ClaimedJob,
            run_at: Timestamp,
            error: &str,
        ) -> Result<(), AppError> {
            self.lose(self.0.retry(job, run_at, error).await).await
        }

        async fn pass_over(
            &self,
            job: &ClaimedJob,
            run_at: Timestamp,
            since: Option<Timestamp>,
        ) -> Result<(), AppError> {
            self.lose(self.0.pass_over(job, run_at, since).await).await
        }

        async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError> {
            self.0.backlog(now).await
        }
    }

    /// A store of dead jobs that does not answer, but for the jobs that it is
    /// to keep, where it is given one to keep them in.
    #[derive(Default)]
    pub struct DeadJobsDown {
        pub keeps: Option<Arc<InMemoryDeadJobRepository>>,
    }

    #[async_trait]
    impl DeadJobRepository for DeadJobsDown {
        async fn insert(&self, job: &DeadJob) -> Result<(), AppError> {
            match &self.keeps {
                Some(dead) => dead.insert(job).await,
                None => Err(internal("the store did not answer")),
            }
        }

        async fn find(&self, _: JobId) -> Result<Option<DeadJob>, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn is_dead(&self, _: JobId) -> Result<bool, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn list(&self, _: Option<&str>, _: PageRequest) -> Result<Page<DeadJob>, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn count(&self) -> Result<u64, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn delete(&self, _: JobId, _: &Change) -> Result<(), AppError> {
            Err(internal("the store did not answer"))
        }

        async fn forget(&self, _: &DeadJob) -> Result<bool, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn forget_retried(&self, _: &DeadJob, _: &Change) -> Result<bool, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn delete_died_before(
            &self,
            _: Timestamp,
            _: &[&str],
            _: u32,
        ) -> Result<u64, AppError> {
            Err(internal("the store did not answer"))
        }
    }

    /// A store of schedules that does nothing for the calls that it is silent
    /// to, and fails them.
    pub struct Falters {
        schedules: Arc<InMemorySchedules>,
        silent_to: Mutex<&'static [&'static str]>,
    }

    impl Falters {
        pub fn new(jobs: &Jobs, silent_to: &'static [&'static str]) -> Arc<Self> {
            Arc::new(Self {
                schedules: jobs.schedules.clone(),
                silent_to: Mutex::new(silent_to),
            })
        }

        pub fn recover(&self) {
            *self.silent_to.lock().unwrap() = &[];
        }

        fn hear(&self, call: &str) -> Result<(), AppError> {
            let silent_to = *self.silent_to.lock().unwrap();
            if silent_to.contains(&call) {
                return Err(internal("the database did not answer"));
            }
            Ok(())
        }
    }

    #[async_trait]
    impl Schedules for Falters {
        async fn claim(
            &self,
            kind: &str,
            time: Timestamp,
            by: Uuid,
            now: Timestamp,
            hold: TimeDelta,
        ) -> Result<TimeClaim, AppError> {
            self.hear("claim")?;
            self.schedules.claim(kind, time, by, now, hold).await
        }

        async fn note(
            &self,
            kind: &str,
            time: Timestamp,
            by: Uuid,
            queued_at: Option<Timestamp>,
        ) -> Result<(), AppError> {
            self.hear("note")?;
            self.schedules.note(kind, time, by, queued_at).await
        }

        async fn release(&self, kind: &str, by: Uuid) -> Result<(), AppError> {
            self.hear("release")?;
            self.schedules.release(kind, by).await
        }

        async fn pass(&self, kind: &str, time: Timestamp) -> Result<(), AppError> {
            self.hear("pass")?;
            self.schedules.pass(kind, time).await
        }

        async fn begin_run(
            &self,
            kind: &str,
            run: Run,
            now: Timestamp,
            hold: TimeDelta,
        ) -> Result<Turn, AppError> {
            self.hear("begin_run")?;
            self.schedules.begin_run(kind, run, now, hold).await
        }

        async fn end_run(&self, kind: &str, id: Uuid) -> Result<(), AppError> {
            self.hear("end_run")?;
            self.schedules.end_run(kind, id).await
        }

        async fn last_queued(&self, kinds: &[&str]) -> Result<Vec<(String, Timestamp)>, AppError> {
            self.hear("last_queued")?;
            self.schedules.last_queued(kinds).await
        }
    }

    /// Queues a `files:DeleteContent` job at `now`, due then.
    pub async fn enqueue(jobs: &Jobs, now: Timestamp) -> Uuid {
        let job = NewJob::new(DELETE_CONTENT, &"files/1").unwrap();
        jobs.at(now).enqueue_job.execute(job, None).await.unwrap()
    }

    /// Queues a job at `now` that dies of its first try.
    pub async fn kill(jobs: &Jobs, now: Timestamp) -> Uuid {
        kill_one_of(jobs, DELETE_CONTENT, now).await
    }

    /// Queues a job of `kind` at `now` that dies of its first try.
    pub async fn kill_one_of(jobs: &Jobs, kind: JobKind, now: Timestamp) -> Uuid {
        let job = NewJob::new(kind, &"files/1").unwrap();
        kill_this(jobs, now, job).await
    }

    /// Queues `job` at `now`, which dies of its first try.
    pub async fn kill_this(jobs: &Jobs, now: Timestamp, job: NewJob) -> Uuid {
        let id = jobs.at(now).enqueue_job.execute(job, None).await.unwrap();
        let claims = jobs.at(now).claim_jobs.execute(10).await.unwrap();
        let gone = AppError::not_found("files.not_found", "no file has that id");
        jobs.at(now)
            .finish_job
            .execute(&claims[0], Err(gone))
            .await
            .unwrap();
        id
    }
}
