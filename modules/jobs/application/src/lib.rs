//! Jobs use cases, one file each. [`EnqueueJob`] is the jobs module's side
//! of `kernel::Jobs`. [`ClaimJobs`] and [`FinishJob`] are what the server's
//! worker runs each try with. [`MeasureBacklog`] and [`CountDeadJobs`] are
//! what its metrics read. [`ReceiveWebhook`] takes what other systems send,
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
mod receive_webhook;
mod retry_dead_job;
mod view;

use std::sync::Arc;

use jobs_domain::{ChangeLog, DeadJobRepository, JobCatalog, JobQueue, UniqueKeys};
use kernel::{Authorizer, ChangeRecords, Clock, TimeDelta};

use crate::change_records::Records;

pub use claim_jobs::{Claim, ClaimJobs, LEASE_GRACE};
pub use count_dead_jobs::CountDeadJobs;
pub use delete_dead_job::DeleteDeadJob;
pub use delete_expired_keys::DeleteExpiredKeys;
pub use delete_old_dead_jobs::DeleteOldDeadJobs;
pub use enqueue_job::EnqueueJob;
pub use enqueue_once::EnqueueOnce;
pub use finish_job::{FinishJob, NO_TURN_WHILE_OFF, Outcome};
pub use get_dead_job::GetDeadJob;
/// What [`ReceiveWebhook`] answers.
pub use jobs_domain::Received;
pub use list_dead_jobs::ListDeadJobs;
pub use measure_backlog::MeasureBacklog;
pub use receive_webhook::ReceiveWebhook;
pub use retry_dead_job::RetryDeadJob;
pub use view::DeadJobView;

/// Every jobs use case, cloned into each transport (REST, GraphQL), and
/// into the server's worker and its metrics.
#[derive(Clone)]
pub struct JobsUseCases {
    pub enqueue_job: EnqueueJob,
    pub enqueue_once: EnqueueOnce,
    pub claim_jobs: ClaimJobs,
    pub finish_job: FinishJob,
    pub list_dead_jobs: ListDeadJobs,
    pub get_dead_job: GetDeadJob,
    pub retry_dead_job: RetryDeadJob,
    pub delete_dead_job: DeleteDeadJob,
    pub delete_old_dead_jobs: DeleteOldDeadJobs,
    pub delete_expired_keys: DeleteExpiredKeys,
    pub measure_backlog: MeasureBacklog,
    pub count_dead_jobs: CountDeadJobs,
    /// Every kind of job the modules declare.
    pub catalog: Arc<JobCatalog>,
    changes: Arc<dyn ChangeLog>,
}

impl JobsUseCases {
    /// `authorizer` decides what each caller may do with dead jobs: the
    /// access module's, in the server. `queue` is where jobs wait, and
    /// `dead` where those that die are kept, which may be another store.
    /// `changes` reads the records that `dead` saves when an admin retries
    /// or deletes one. `keys` holds the keys of the jobs unique by one,
    /// whatever the queue. `catalog` holds every kind of job the modules
    /// declare, and `dead_retention` is how long a dead job waits for an
    /// admin before it is forgotten.
    #[allow(clippy::too_many_arguments)] // one argument per store, then the settings
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        queue: Arc<dyn JobQueue>,
        dead: Arc<dyn DeadJobRepository>,
        changes: Arc<dyn ChangeLog>,
        keys: Arc<dyn UniqueKeys>,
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
            finish_job: FinishJob::new(queue.clone(), dead.clone(), keys.clone(), clock.clone()),
            delete_expired_keys: DeleteExpiredKeys::new(keys, clock.clone()),
            measure_backlog: MeasureBacklog::new(queue.clone(), clock.clone()),
            count_dead_jobs: CountDeadJobs::new(dead.clone()),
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
            delete_old_dead_jobs: DeleteOldDeadJobs::new(dead, &catalog, clock, dead_retention),
            catalog,
            changes,
        }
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
    use jobs_domain::{Backlog, ChangeLog, ClaimedJob, JobCatalog, JobQueue, QueuedJob};
    use jobs_infrastructure::{InMemoryDeadJobRepository, InMemoryJobQueue, InMemoryUniqueKeys};
    use kernel::{
        Actor, AppError, Change, ChangeFilter, FixedClock, JobKind, NewJob, PageRequest, TimeDelta,
        Timestamp,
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
                authorizer: Arc::new(authorizer),
            }
        }

        /// The use cases, with the clock at `now`.
        pub fn at(&self, now: Timestamp) -> JobsUseCases {
            self.with_kinds(now, &[DELETE_CONTENT, SEND_RECEIPT, ERASE_USER_DATA])
        }

        /// The use cases of a release that also knows `kind`, such as a
        /// newer one, with the clock at `now`.
        pub fn knowing(&self, now: Timestamp, kind: JobKind) -> JobsUseCases {
            self.with_kinds(now, &[DELETE_CONTENT, SEND_RECEIPT, ERASE_USER_DATA, kind])
        }

        fn with_kinds(&self, now: Timestamp, kinds: &[JobKind]) -> JobsUseCases {
            JobsUseCases::new(
                self.authorizer.clone(),
                self.queue.clone(),
                self.dead.clone(),
                self.dead.clone(),
                self.keys.clone(),
                JobCatalog::new(kinds.iter().copied()).unwrap(),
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
