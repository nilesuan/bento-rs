//! What the server does on a timer, beside the job worker: deleting what
//! the modules keep past its retention period (ADR 0039), queuing a job
//! for each email that no job has sent (ADR 0103), queuing each day's sweep
//! of the contents that no file record names (ADR 0164), and writing rows
//! anew after a change of a module's key (ADR 0181). Each module does so with
//! its own rows; the sweeper runs them.

use std::{collections::BTreeMap, error::Error as _, sync::Arc, time::Duration};

use files_application::SweepUnusedContent;
use identity_application::{DeleteExpiredTokens, DeletedTokens};
use jobs_application::{DeleteExpiredKeys, DeleteOldDeadJobs};
use kernel::{AppError, Sweep, SweptBatch};
use notifications_application::{DeleteOldNotifications, RequeueOverdueEmails};
use platform::{crypto::ModuleKeys, telemetry};
use tokio::{
    sync::watch,
    time::{Interval, MissedTickBehavior},
};
use tracing::Instrument;
use users_application::DeleteEndedErasures;

use crate::{Heartbeat, Modules, module::ModuleSweep};

/// How often each instance deletes what is past its retention period, the
/// first time as it starts.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// How long one batch of a project's module may take: what it waits for may
/// never come, and meanwhile no other module's rows would go, nor could the
/// process stop. As long as a job gets by default, so that a grace period
/// that covers those covers it too.
const PROJECT_BATCH_TIMEOUT: Duration = Duration::from_secs(60);

/// How often each instance looks for emails that no job has sent, the first
/// time as it starts.
pub const REQUEUE_INTERVAL: Duration = Duration::from_secs(60);

/// How often each instance looks for rows that an older version of a module's
/// key encrypted or signed, the first time as it starts.
pub const KEYS_INTERVAL: Duration = Duration::from_secs(60);

/// How long the search for those emails may go without going round before
/// it counts as stuck. It goes round at each batch: one waits for the
/// database, then queues [`RequeueOverdueEmails::BATCH_SIZE`] jobs, within
/// [`ENQUEUE_TIMEOUT`](crate::jobs::ENQUEUE_TIMEOUT) each, which takes 5
/// minutes at most, and the next follows at once or a
/// [`REQUEUE_INTERVAL`] later.
pub const REQUEUE_STALL: Duration = Duration::from_secs(10 * 60);

/// What one sweep deleted, by table. Counts only: nothing the rows held is
/// recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Swept {
    /// Refresh tokens, email links' tokens, client secrets and connected
    /// apps.
    pub tokens: DeletedTokens,
    pub notifications: u64,
    pub dead_jobs: u64,
    /// The keys of unique jobs, and the deliveries of webhooks, that no job
    /// holds any more.
    pub unique_keys: u64,
    /// The records of users' erasures that ended long enough ago that their
    /// ids are no longer refused.
    pub erasures: u64,
    /// What the project's modules keep for a while
    /// ([`Parts::sweep`](crate::Parts::sweep)): the module, what it calls
    /// the rows, and how many went, if any did.
    pub project: BTreeMap<(&'static str, &'static str), u64>,
}

impl Swept {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Deletes, in every module, what is kept past its retention period: the
/// identity module's tokens that stopped working, the notifications that
/// were sent or given up on, the dead jobs that no admin acted on, the keys
/// of unique jobs that expired, those of webhooks' deliveries among them (ADR
/// 0228), the records of users' erasures that ended long enough ago (ADR
/// 0094), and what the project's modules sweep.
///
/// Each instance runs one, every [`SWEEP_INTERVAL`]. Each use case deletes
/// a bounded batch of rows that no other instance holds, and the sweeper
/// runs it again while its batch is full, so instances that sweep at once
/// share the work rather than wait for each other.
///
/// In the same way, every [`REQUEUE_INTERVAL`], it has a job queued for each
/// email that is overdue: see [`RequeueOverdueEmails`]. And with each sweep,
/// it has the next day's sweep of the contents that no file record names
/// queued, which the first instance to ask queues: see
/// [`SweepUnusedContent`]. And every [`KEYS_INTERVAL`], it goes on with a
/// change of a module's key: see [`ModuleKeys::tend`].
#[derive(Clone)]
pub struct Sweeper {
    /// `None` when an identity provider keeps the accounts.
    tokens: Option<DeleteExpiredTokens>,
    notifications: DeleteOldNotifications,
    dead_jobs: DeleteOldDeadJobs,
    unique_keys: DeleteExpiredKeys,
    erasures: DeleteEndedErasures,
    project: Vec<ModuleSweep>,
    /// `None` while the files module is off: nobody could stop it.
    unused_contents: Option<SweepUnusedContent>,
    overdue_emails: RequeueOverdueEmails,
    keys: Vec<ModuleKeys>,
    /// Of the search for overdue emails.
    heartbeat: Heartbeat,
}

impl Sweeper {
    pub fn new(modules: &Modules) -> Self {
        Self {
            tokens: modules.identity.delete_expired_tokens().cloned(),
            notifications: modules.notifications.delete_old.clone(),
            dead_jobs: modules.jobs.delete_old_dead_jobs.clone(),
            unique_keys: modules.jobs.delete_expired_keys.clone(),
            erasures: modules.users.delete_ended_erasures.clone(),
            project: modules.plugged.sweeps.clone(),
            unused_contents: modules
                .files
                .as_ref()
                .map(|files| files.sweep_unused_content.clone()),
            overdue_emails: modules.notifications.requeue_overdue.clone(),
            keys: modules.keys.clone(),
            heartbeat: Heartbeat::new("the search for overdue emails", REQUEUE_STALL),
        }
    }

    /// What the search for overdue emails beats at each batch: the liveness
    /// of `work` reads it. An email whose job is lost depends on that
    /// search. The deletions have no heartbeat: nothing waits for them.
    pub fn heartbeat(&self) -> Heartbeat {
        self.heartbeat.clone()
    }

    /// Sweeps every [`SWEEP_INTERVAL`], looks for overdue emails every
    /// [`REQUEUE_INTERVAL`], and tends to the modules' keys every
    /// [`KEYS_INTERVAL`], until `shutdown` turns true. It then stops once
    /// the batch it is deleting has gone, or, if it is a project's, has had
    /// its minute, and the job it is queuing is in the queue, or has taken
    /// [`ENQUEUE_TIMEOUT`] without getting there, and the rows it is writing
    /// anew are saved. The three run side by side, so that a long sweep
    /// holds up no email.
    ///
    /// [`ENQUEUE_TIMEOUT`]: crate::jobs::ENQUEUE_TIMEOUT
    pub async fn run(self, shutdown: watch::Receiver<bool>) {
        let sweeps = async {
            let mut timer = Timer::every(SWEEP_INTERVAL, &shutdown);
            while timer.tick().await {
                self.sweep(&shutdown).await;
            }
        };
        let requeues = async {
            let _running = self.heartbeat.running();
            let mut timer = Timer::every(REQUEUE_INTERVAL, &shutdown);
            while timer.tick().await {
                self.requeue_emails(&shutdown).await;
            }
        };
        let keys = async {
            let mut timer = Timer::every(KEYS_INTERVAL, &shutdown);
            while timer.tick().await {
                self.tend_keys(&shutdown).await;
            }
        };
        tokio::join!(sweeps, requeues, keys);
        tracing::info!("retention sweeper stopped");
    }

    /// Has a job queued for each overdue email, a batch at a time, until
    /// none has a full batch left or `shutdown` is true. Returns how many
    /// got one. A batch that fails is logged, and ends the run: the next
    /// ones find the rest. Once `shutdown` turns true, it queues no job but
    /// the one in hand, and gives back the emails that got none, for another
    /// instance to find.
    pub async fn requeue_emails(&self, shutdown: &watch::Receiver<bool>) -> u32 {
        let mut queued = 0;
        let result = drain(
            shutdown,
            || async {
                self.heartbeat.beat();
                let batch = self.overdue_emails.execute(|| *shutdown.borrow());
                batch.await.map_err(|err| (0, err))
            },
            |batch: &u32| *batch >= RequeueOverdueEmails::BATCH_SIZE,
            |batch| queued += batch,
        )
        .await;
        if let Err(err) = result {
            tracing::error!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                "queuing jobs for overdue emails failed"
            );
        }
        if queued > 0 {
            tracing::warn!(
                emails = queued,
                overdue_secs = RequeueOverdueEmails::OVERDUE.num_seconds(),
                "emails that no job had sent long after they were due got a new job"
            );
        }
        queued
    }

    /// Goes over the rows of each module that an older version of its key
    /// encrypted or signed, and retires the versions that none needs any
    /// more, until `shutdown` is true. A module that fails is logged, and
    /// holds up no other: the next time tries again.
    pub async fn tend_keys(&self, shutdown: &watch::Receiver<bool>) {
        for keys in &self.keys {
            if let Err(err) = keys.tend(&|| *shutdown.borrow()).await {
                tracing::error!(
                    module = keys.module(),
                    error = err.source().unwrap_or(&err),
                    details = ?err,
                    "going over the rows after a change of the module's key failed"
                );
            }
        }
    }

    /// Deletes a batch at a time from each module, until none has a full
    /// batch left, then has the next day's sweep of unused contents queued.
    /// Once `shutdown` is true it starts no other batch, in this module or
    /// the next, queues nothing, and returns what the batches it finished
    /// deleted. A module that fails is logged, and the others are swept all
    /// the same; the next sweep tries again.
    pub async fn sweep(&self, shutdown: &watch::Receiver<bool>) -> Swept {
        let mut swept = Swept::default();
        if let Some(tokens) = &self.tokens {
            let result = drain(
                shutdown,
                || async move {
                    let mut batch = DeletedTokens::default();
                    match tokens.execute(&mut batch).await {
                        Ok(()) => Ok(batch),
                        // The stores before the one that failed deleted
                        // their rows: `batch` counts them.
                        Err(error) => Err((batch, error)),
                    }
                },
                |batch: &DeletedTokens| batch.is_full(),
                |batch| {
                    swept.tokens.refresh_tokens += batch.refresh_tokens;
                    swept.tokens.link_tokens += batch.link_tokens;
                    swept.tokens.client_secrets += batch.client_secrets;
                    swept.tokens.connected_apps += batch.connected_apps;
                    swept.tokens.revocations += batch.revocations;
                    swept.tokens.attempt_counts += batch.attempt_counts;
                },
            )
            .await;
            failed("identity", None, result);
        }
        let result = drain(
            shutdown,
            || async { self.notifications.execute().await.map_err(|err| (0, err)) },
            |batch: &u64| *batch >= u64::from(DeleteOldNotifications::BATCH_SIZE),
            |batch| swept.notifications += batch,
        )
        .await;
        failed("notifications", None, result);
        let result = drain(
            shutdown,
            || async { self.dead_jobs.execute().await.map_err(|err| (0, err)) },
            |batch: &u64| *batch >= u64::from(DeleteOldDeadJobs::BATCH_SIZE),
            |batch| swept.dead_jobs += batch,
        )
        .await;
        failed("jobs", Some("dead jobs"), result);
        let result = drain(
            shutdown,
            || async { self.unique_keys.execute().await.map_err(|err| (0, err)) },
            |batch: &u64| *batch >= u64::from(DeleteExpiredKeys::BATCH_SIZE),
            |batch| swept.unique_keys += batch,
        )
        .await;
        failed("jobs", Some("unique keys"), result);
        let result = drain(
            shutdown,
            || async { self.erasures.execute().await.map_err(|err| (0, err)) },
            |batch: &u64| *batch >= u64::from(DeleteEndedErasures::BATCH_SIZE),
            |batch| swept.erasures += batch,
        )
        .await;
        failed("users", None, result);

        if !swept.is_empty() {
            tracing::info!(
                identity.refresh_tokens = swept.tokens.refresh_tokens,
                identity.one_time_tokens = swept.tokens.link_tokens,
                identity.client_secrets = swept.tokens.client_secrets,
                identity.connected_apps = swept.tokens.connected_apps,
                identity.revoked_tokens = swept.tokens.revocations,
                identity.attempt_counts = swept.tokens.attempt_counts,
                notifications.notifications = swept.notifications,
                jobs.dead_jobs = swept.dead_jobs,
                jobs.unique_keys = swept.unique_keys,
                users.erasures = swept.erasures,
                "deleted rows kept past their retention period"
            );
        }
        self.sweep_the_projects(shutdown, &mut swept.project).await;
        if let Some(unused_contents) = &self.unused_contents
            && !*shutdown.borrow()
            && let Err(err) = unused_contents.schedule().await
        {
            tracing::error!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                "queuing the next day's sweep of the contents that no file record names failed"
            );
        }
        swept
    }

    /// Does the same in the project's modules, in the order of its list,
    /// and logs what went from each.
    async fn sweep_the_projects(
        &self,
        shutdown: &watch::Receiver<bool>,
        swept: &mut BTreeMap<(&'static str, &'static str), u64>,
    ) {
        for ModuleSweep {
            module,
            rows,
            sweep,
        } in &self.project
        {
            let mut deleted = 0;
            let result = drain(
                shutdown,
                || async {
                    let batch = a_projects_batch(Arc::clone(sweep)).await;
                    batch.map_err(|err| (SweptBatch::new(0, 1), err))
                },
                // One that deletes nothing has nothing more to delete,
                // whatever it says: it would be asked again for ever.
                |batch: &SweptBatch| batch.full && batch.deleted > 0,
                |batch| deleted += batch.deleted,
            )
            .await;
            failed(module, Some(rows), result);
            if deleted > 0 {
                tracing::info!(
                    module,
                    rows,
                    deleted,
                    "deleted rows kept past their retention period"
                );
                *swept.entry((module, rows)).or_default() += deleted;
            }
        }
    }
}

/// Deletes a batch of a project's module, in a task of its own, so that a
/// panic fails the batch rather than the sweeper, and stops it once it has
/// taken [`PROJECT_BATCH_TIMEOUT`].
async fn a_projects_batch(sweep: Arc<dyn Sweep>) -> Result<SweptBatch, AppError> {
    let task = tokio::spawn(
        telemetry::in_current_reports(async move { sweep.sweep().await }).in_current_span(),
    );
    let abort = task.abort_handle();
    match tokio::time::timeout(PROJECT_BATCH_TIMEOUT, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(err)) => Err(AppError::internal(format!("the batch failed: {err}"))),
        Err(_) => {
            abort.abort();
            Err(AppError::internal(format!(
                "the batch took longer than {PROJECT_BATCH_TIMEOUT:?}"
            )))
        }
    }
}

/// Says when to do something again, until it is time to stop.
pub(crate) struct Timer {
    interval: Interval,
    shutdown: watch::Receiver<bool>,
}

impl Timer {
    /// Ticks at once, then every `period`, until `shutdown` turns true.
    pub(crate) fn every(period: Duration, shutdown: &watch::Receiver<bool>) -> Self {
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            interval,
            shutdown: shutdown.clone(),
        }
    }

    /// Has the next tick come `after` this long, and the others from then on.
    pub(crate) fn wait(&mut self, after: Duration) {
        self.interval.reset_after(after);
    }

    /// Waits for the next tick. False when it is time to stop instead.
    pub(crate) async fn tick(&mut self) -> bool {
        if *self.shutdown.borrow() {
            return false;
        }
        tokio::select! {
            _ = self.interval.tick() => true,
            _ = self.shutdown.changed() => false,
        }
    }
}

/// Runs `batch` again while each comes back `full`, and hands each batch's
/// count to `add`. It starts no batch once `shutdown` is true, and stops at
/// the first that fails, after counting any deletions completed in it.
async fn drain<T, F>(
    shutdown: &watch::Receiver<bool>,
    mut batch: impl FnMut() -> F,
    full: impl Fn(&T) -> bool,
    mut add: impl FnMut(T),
) -> Result<(), AppError>
where
    F: Future<Output = Result<T, (T, AppError)>>,
{
    while !*shutdown.borrow() {
        let deleted = match batch().await {
            Ok(deleted) => deleted,
            Err((partial, error)) => {
                add(partial);
                return Err(error);
            }
        };
        let more = full(&deleted);
        add(deleted);
        if !more {
            break;
        }
    }
    Ok(())
}

/// Logs that `module`'s rows could not be deleted, and which, if it has more
/// than one kind and tells them apart.
fn failed(module: &'static str, rows: Option<&'static str>, result: Result<(), AppError>) {
    if let Err(err) = result {
        tracing::error!(
            module,
            rows,
            error = err.source().unwrap_or(&err),
            details = ?err,
            "deleting rows past their retention period failed"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicU32, AtomicU64, Ordering},
        },
        time::Duration,
    };

    use async_trait::async_trait;
    use files_application::SweepUnusedContent;
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use jobs_application::{DeleteExpiredKeys, DeleteOldDeadJobs};
    use jobs_domain::{DeadJob, DeadJobRepository, JobCatalog, JobId};
    use jobs_infrastructure::InMemoryUniqueKeys;
    use kernel::{
        AppError, Clock, FixedClock, Jobs, NewJob, Page, PageRequest, Sweep, SweptBatch,
        SystemClock, TimeDelta, Timestamp,
        testing::{FakeFeatures, FakeJobs, TracedErrors},
    };
    use notifications_application::{DeleteOldNotifications, RequeueOverdueEmails};
    use notifications_domain::{
        Claim, DeliveryHold, Email, EmailAddress, Message, Notification, NotificationId,
        NotificationRepository, Subject,
    };
    use notifications_infrastructure::InMemoryNotificationRepository;
    use tokio::sync::watch;
    use users_application::DeleteEndedErasures;
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    use super::{
        PROJECT_BATCH_TIMEOUT, REQUEUE_INTERVAL, REQUEUE_STALL, SWEEP_INTERVAL, Sweeper, Swept,
        drain,
    };
    use crate::{
        Heartbeat, InMemory, Off, OffModules, Settings, jobs::ENQUEUE_TIMEOUT, module::ModuleSweep,
        testing::program,
    };

    #[tokio::test]
    async fn drains_while_batches_are_full() {
        let (_stop, stopped) = watch::channel(false);
        let batches = AtomicU32::new(0);
        let mut total = 0;

        let result = drain(
            &stopped,
            || {
                let earlier = batches.fetch_add(1, Ordering::SeqCst);
                async move { Ok::<_, (_, AppError)>(if earlier < 2 { 10 } else { 3 }) }
            },
            |batch: &u32| *batch == 10,
            |batch| total += batch,
        )
        .await;

        assert!(result.is_ok());
        assert_eq!(batches.load(Ordering::SeqCst), 3);
        assert_eq!(total, 23);
    }

    #[tokio::test]
    async fn starts_no_batch_once_asked_to_stop() {
        let (stop, stopped) = watch::channel(false);
        stop.send_replace(true);
        let mut batches = 0;

        drain(
            &stopped,
            || {
                batches += 1;
                async { Ok::<_, (_, AppError)>(10) }
            },
            |batch: &u32| *batch == 10,
            |_| {},
        )
        .await
        .unwrap();

        assert_eq!(batches, 0);
    }

    #[tokio::test]
    async fn stops_after_counting_full_and_partial_batches_when_a_batch_fails() {
        let (_stop, stopped) = watch::channel(false);
        let batches = AtomicU32::new(0);
        let mut total = 0;

        let result = drain(
            &stopped,
            || {
                let earlier = batches.fetch_add(1, Ordering::SeqCst);
                async move {
                    if earlier == 0 {
                        Ok(10)
                    } else {
                        Err((3, AppError::internal("the database does not answer")))
                    }
                }
            },
            |batch: &u32| *batch == 10,
            |batch| total += batch,
        )
        .await;

        assert!(result.is_err());
        assert_eq!(batches.load(Ordering::SeqCst), 2);
        assert_eq!(total, 13);
    }

    #[tokio::test]
    async fn a_worker_started_with_shutdown_set_returns_without_a_batch() {
        let (_stop, stopped) = watch::channel(true);
        let (outbox, dead_jobs) = (FullBatches::new(None), FullBatches::new(None));

        tokio::time::timeout(
            Duration::from_secs(1),
            sweeper(&outbox, &dead_jobs).run(stopped),
        )
        .await
        .expect("an already stopped sweeper should return");

        assert_eq!(outbox.batches(), 0);
        assert_eq!(dead_jobs.batches(), 0);
    }

    #[tokio::test]
    async fn a_sweep_asked_to_stop_starts_no_batch() {
        let (stop, stopped) = watch::channel(false);
        stop.send_replace(true);
        let (outbox, dead_jobs) = (FullBatches::new(None), FullBatches::new(None));

        let swept = sweeper(&outbox, &dead_jobs).sweep(&stopped).await;

        assert_eq!(swept, Swept::default());
        assert_eq!(outbox.batches(), 0);
        assert_eq!(dead_jobs.batches(), 0);
    }

    #[tokio::test]
    async fn a_sweep_asked_to_stop_counts_the_batch_in_hand_and_starts_no_other() {
        let (stop, stopped) = watch::channel(false);
        let outbox = FullBatches::new(Some(stop));
        let dead_jobs = FullBatches::new(None);

        let swept = sweeper(&outbox, &dead_jobs).sweep(&stopped).await;

        assert_eq!(
            swept,
            Swept {
                notifications: u64::from(DeleteOldNotifications::BATCH_SIZE),
                ..Swept::default()
            }
        );
        assert_eq!(
            outbox.batches(),
            1,
            "not its next, though this one was full"
        );
        assert_eq!(dead_jobs.batches(), 0, "nor the next module's");
    }

    /// Error trackers tell failures apart by the error, and a JSON log
    /// keeps only its message: the rest is in `details`.
    #[tokio::test]
    async fn a_module_that_fails_is_logged_with_its_cause_as_the_error() {
        let traced = TracedErrors::start();
        let (_stop, stopped) = watch::channel(false);
        let (outbox, dead_jobs) = (FullBatches::down(), FullBatches::down());

        let swept = sweeper(&outbox, &dead_jobs).sweep(&stopped).await;

        assert_eq!(swept, Swept::default());
        let events = traced.events();
        let modules: Vec<_> = events
            .iter()
            .map(|event| event.fields["module"].as_str())
            .collect();
        assert_eq!(
            modules,
            ["notifications", "jobs"],
            "the next is swept all the same"
        );
        for event in &events {
            assert_eq!(
                event.message,
                "deleting rows past their retention period failed"
            );
            assert_eq!(event.errors["error"], ["the database does not answer"]);
            let details = &event.fields["details"];
            assert!(
                details.contains("Internal") && details.contains("the database does not answer"),
                "{details}"
            );
        }
    }

    /// Rows of a project's module, which go ten at a time.
    struct Rows {
        left: AtomicU64,
        batches: AtomicU32,
        down: bool,
    }

    impl Rows {
        fn new(left: u64) -> Arc<Self> {
            Arc::new(Self {
                left: AtomicU64::new(left),
                batches: AtomicU32::new(0),
                down: false,
            })
        }

        fn down() -> Arc<Self> {
            Arc::new(Self {
                left: AtomicU64::new(1),
                batches: AtomicU32::new(0),
                down: true,
            })
        }

        /// How many are left, and how many batches were asked for.
        fn now(&self) -> (u64, u32) {
            let batches = self.batches.load(Ordering::SeqCst);
            (self.left.load(Ordering::SeqCst), batches)
        }
    }

    #[async_trait]
    impl Sweep for Rows {
        async fn sweep(&self) -> Result<SweptBatch, AppError> {
            self.batches.fetch_add(1, Ordering::SeqCst);
            if self.down {
                return Err(AppError::internal("the database does not answer"));
            }
            let left = self.left.load(Ordering::SeqCst);
            let deleted = left.min(10);
            self.left.store(left - deleted, Ordering::SeqCst);
            Ok(SweptBatch::new(deleted, 10))
        }
    }

    /// A project's rows: the module, what it calls them, and what deletes
    /// them.
    type Kind = (&'static str, &'static str, Arc<dyn Sweep>);

    /// A sweeper of a project's modules, in the order given.
    fn sweeps(project: impl IntoIterator<Item = Kind>) -> Sweeper {
        let none = FullBatches::empty();
        let project = project.into_iter();
        let project = project.map(|(module, rows, sweep)| ModuleSweep {
            module,
            rows,
            sweep,
        });
        Sweeper {
            project: project.collect(),
            ..sweeper(&none, &none)
        }
    }

    #[tokio::test]
    async fn a_projects_rows_go_a_batch_at_a_time_until_none_is_left() {
        let (_stop, stopped) = watch::channel(false);
        let (holds, notices, fines) = (Rows::new(23), Rows::new(20), Rows::new(0));

        let swept = sweeps([
            ("books", "holds", holds.clone() as Arc<dyn Sweep>),
            ("books", "notices", notices.clone()),
            ("members", "fines", fines.clone()),
        ])
        .sweep(&stopped)
        .await;

        assert_eq!(holds.now(), (0, 3), "the third was not full");
        assert_eq!(notices.now(), (0, 3), "the third found none");
        assert_eq!(fines.now(), (0, 1));
        let deleted = [(("books", "holds"), 23), (("books", "notices"), 20)];
        assert_eq!(
            swept,
            Swept {
                project: deleted.into(),
                ..Swept::default()
            },
            "a kind of row that none went of is left out"
        );
    }

    #[tokio::test]
    async fn a_projects_module_that_fails_is_logged_and_the_next_is_swept_all_the_same() {
        let traced = TracedErrors::start();
        let (_stop, stopped) = watch::channel(false);
        let (broken, fines) = (Rows::down(), Rows::new(7));

        let swept = sweeps([
            ("books", "holds", broken.clone() as Arc<dyn Sweep>),
            ("members", "fines", fines.clone()),
        ])
        .sweep(&stopped)
        .await;

        assert_eq!(broken.now(), (1, 1), "not tried again before the next hour");
        assert_eq!(swept.project, [(("members", "fines"), 7)].into());
        let events = traced.events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].fields["module"], "books");
        assert_eq!(events[0].fields["rows"], "holds");
        assert_eq!(events[0].errors["error"], ["the database does not answer"]);
    }

    /// Never answers.
    struct Stalls;

    #[async_trait]
    impl Sweep for Stalls {
        async fn sweep(&self) -> Result<SweptBatch, AppError> {
            std::future::pending().await
        }
    }

    struct Panics;

    #[async_trait]
    impl Sweep for Panics {
        async fn sweep(&self) -> Result<SweptBatch, AppError> {
            panic!("a bug of the project's");
        }
    }

    /// The clock moves only while every task waits.
    #[tokio::test(start_paused = true)]
    async fn a_projects_sweep_that_stalls_or_panics_holds_up_no_other() {
        let traced = TracedErrors::start();
        let (_stop, stopped) = watch::channel(false);
        let fines = Rows::new(7);
        let sweeper = sweeps([
            ("books", "holds", Arc::new(Stalls) as Arc<dyn Sweep>),
            ("books", "notices", Arc::new(Panics)),
            ("members", "fines", fines.clone()),
        ]);
        let started = tokio::time::Instant::now();

        let swept = tokio::time::timeout(SWEEP_INTERVAL, sweeper.sweep(&stopped))
            .await
            .expect("it ends before the next is due");

        assert_eq!(swept.project, [(("members", "fines"), 7)].into());
        assert_eq!(started.elapsed(), PROJECT_BATCH_TIMEOUT);
        let events = traced.events();
        let [stalled, panicked] = events.as_slice() else {
            panic!("an error for each: {events:?}");
        };
        assert_eq!(stalled.fields["rows"], "holds");
        assert_eq!(stalled.errors["error"], ["the batch took longer than 60s"]);
        assert_eq!(panicked.fields["rows"], "notices");
        let cause = &panicked.errors["error"][0];
        assert!(cause.starts_with("the batch failed: task "), "{cause}");
    }

    /// The clock moves only while every task waits.
    #[tokio::test(start_paused = true)]
    async fn a_sweeper_whose_project_stalls_still_stops() {
        let (stop, stopped) = watch::channel(false);
        let fines = Rows::new(7);
        let sweeper = sweeps([
            ("books", "holds", Arc::new(Stalls) as Arc<dyn Sweep>),
            ("members", "fines", fines.clone()),
        ]);
        let running = tokio::spawn(sweeper.run(stopped));
        tokio::time::sleep(Duration::from_secs(1)).await;
        let told = tokio::time::Instant::now();

        stop.send_replace(true);
        tokio::time::timeout(SWEEP_INTERVAL, running)
            .await
            .expect("it stops")
            .unwrap();

        assert!(told.elapsed() < PROJECT_BATCH_TIMEOUT);
        assert_eq!(fines.now(), (7, 0), "it starts no other");
    }

    #[tokio::test]
    async fn a_sweep_asked_to_stop_starts_none_of_a_projects() {
        let (_stop, stopped) = watch::channel(true);
        let holds = Rows::new(23);

        let swept = sweeps([("books", "holds", holds.clone() as Arc<dyn Sweep>)])
            .sweep(&stopped)
            .await;

        assert_eq!(swept, Swept::default());
        assert_eq!(holds.now(), (23, 0));
    }

    /// A module that says there is more and deletes nothing would keep the
    /// sweeper from every other, and from stopping.
    #[tokio::test]
    async fn a_projects_sweep_that_deletes_nothing_is_not_asked_again() {
        struct SaysMore(AtomicU32);

        #[async_trait]
        impl Sweep for SaysMore {
            async fn sweep(&self) -> Result<SweptBatch, AppError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(SweptBatch {
                    deleted: 0,
                    full: true,
                })
            }
        }

        let (_stop, stopped) = watch::channel(false);
        let says_more = Arc::new(SaysMore(AtomicU32::new(0)));
        let sweeper = sweeps([("books", "holds", says_more.clone() as Arc<dyn Sweep>)]);

        let swept = tokio::time::timeout(Duration::from_secs(5), sweeper.sweep(&stopped))
            .await
            .expect("the sweep ends");

        assert_eq!(swept, Swept::default());
        assert_eq!(says_more.0.load(Ordering::SeqCst), 1);
    }

    /// Adds `count` emails to `outbox`, each due so long ago that it is
    /// overdue.
    async fn leave_behind(outbox: &InMemoryNotificationRepository, count: u32) {
        let due = SystemClock.now() - RequeueOverdueEmails::OVERDUE;
        for _ in 0..count {
            let email = Email::new(
                EmailAddress::parse("ada@example.com").unwrap(),
                Subject::parse("Hello").unwrap(),
                "Hi",
            );
            let email = Notification::new(Message::Email(email), due);
            outbox.insert(&email).await.unwrap();
        }
    }

    fn requeues(
        outbox: Arc<dyn NotificationRepository>,
        jobs: &Arc<impl Jobs + 'static>,
    ) -> Sweeper {
        let none = FullBatches::empty();
        Sweeper {
            overdue_emails: RequeueOverdueEmails::new(outbox, jobs.clone(), Arc::new(SystemClock)),
            ..sweeper(&none, &none)
        }
    }

    #[tokio::test]
    async fn each_overdue_email_gets_a_job_however_many_there_are() {
        let (_stop, stopped) = watch::channel(false);
        let (outbox, jobs) = (
            InMemoryNotificationRepository::default(),
            Arc::new(FakeJobs::new()),
        );
        leave_behind(&outbox, RequeueOverdueEmails::BATCH_SIZE + 1).await;
        let sweeper = requeues(Arc::new(outbox), &jobs);

        let queued = sweeper.requeue_emails(&stopped).await;

        assert_eq!(queued, RequeueOverdueEmails::BATCH_SIZE + 1);
        assert_eq!(jobs.enqueued().len(), queued as usize);
        assert_eq!(sweeper.requeue_emails(&stopped).await, 0, "each has one");
    }

    #[tokio::test]
    async fn asked_to_stop_it_queues_no_job_and_looks_for_no_other_overdue_emails() {
        let (stop, stopped) = watch::channel(false);
        let outbox = FullBatches::new(Some(stop));
        let jobs = Arc::new(FakeJobs::new());

        let queued = requeues(outbox.clone(), &jobs)
            .requeue_emails(&stopped)
            .await;

        assert_eq!((queued, jobs.enqueued().len()), (0, 0));
        assert_eq!(outbox.batches(), 1, "though it was full");
    }

    /// Takes no job, and says so after as long as it is told, if ever.
    struct NoAnswerFor(Duration);

    #[async_trait]
    impl Jobs for NoAnswerFor {
        async fn enqueue(&self, _: NewJob) -> Result<Uuid, AppError> {
            tokio::time::sleep(self.0).await;
            Err(AppError::internal("the job queue did not answer"))
        }

        fn enqueue_without_waiting(&self, _: NewJob, _: Box<dyn FnOnce(AppError) + Send>) {
            unreachable!("a run waits, since it gives back the emails that got no job");
        }
    }

    /// The clock moves only while every task waits.
    #[tokio::test(start_paused = true)]
    async fn told_to_stop_while_the_queue_does_not_answer_it_gives_the_emails_back() {
        let (stop, stopped) = watch::channel(false);
        let outbox = InMemoryNotificationRepository::default();
        leave_behind(&outbox, 3).await;
        let slow = Arc::new(NoAnswerFor(ENQUEUE_TIMEOUT));
        let running = tokio::spawn(requeues(Arc::new(outbox.clone()), &slow).run(stopped));
        tokio::time::sleep(Duration::from_secs(1)).await;
        let told = tokio::time::Instant::now();

        stop.send_replace(true);
        running.await.unwrap();

        assert!(told.elapsed() < ENQUEUE_TIMEOUT, "it waited for one job");
        let (_stop, stopped) = watch::channel(false);
        let next = requeues(Arc::new(outbox), &Arc::new(FakeJobs::new()));
        assert_eq!(next.requeue_emails(&stopped).await, 3, "found at once");
    }

    /// The clock moves only while every task waits.
    #[tokio::test(start_paused = true)]
    async fn a_search_for_overdue_emails_that_never_ends_is_seen_to_be_stuck() {
        let (_stop, stopped) = watch::channel(false);
        let never = Arc::new(NoAnswerFor(Duration::MAX));
        let sweeper = requeues(FullBatches::new(None), &never);
        let heartbeat = sweeper.heartbeat();
        tokio::spawn(sweeper.run(stopped));

        tokio::time::sleep(REQUEUE_STALL).await;
        assert_eq!(heartbeat.alive(), Ok(()), "it may take that long");
        tokio::time::sleep(Duration::from_secs(1)).await;

        let problem = heartbeat.alive().unwrap_err();
        assert!(
            problem.starts_with("the search for overdue emails has not gone round in "),
            "{problem}"
        );
    }

    #[test]
    fn a_batch_of_overdue_emails_ends_before_the_search_counts_as_stuck() {
        let batch = ENQUEUE_TIMEOUT * RequeueOverdueEmails::BATCH_SIZE;

        let spare = REQUEUE_STALL.saturating_sub(batch + REQUEUE_INTERVAL);

        assert!(spare >= Duration::from_secs(60), "{spare:?}");
    }

    #[tokio::test]
    async fn overdue_emails_that_cannot_be_looked_for_are_logged_with_the_cause_as_the_error() {
        let traced = TracedErrors::start();
        let (_stop, stopped) = watch::channel(false);

        let queued = requeues(FullBatches::down(), &Arc::new(FakeJobs::new()))
            .requeue_emails(&stopped)
            .await;

        assert_eq!(queued, 0);
        let events = traced.events();
        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert_eq!(event.message, "queuing jobs for overdue emails failed");
        assert_eq!(event.errors["error"], ["the database does not answer"]);
        let details = &event.fields["details"];
        assert!(
            details.contains("Internal") && details.contains("the database does not answer"),
            "{details}"
        );
    }

    /// The clock moves only while every task waits: an hour of it takes no
    /// time.
    #[tokio::test(start_paused = true)]
    async fn a_running_sweeper_looks_for_overdue_emails_each_minute_and_sweeps_each_hour() {
        let (stop, stopped) = watch::channel(false);
        let (emails, others) = (FullBatches::empty(), FullBatches::empty());
        let sweeper = Sweeper {
            overdue_emails: RequeueOverdueEmails::new(
                emails.clone(),
                Arc::new(FakeJobs::new()),
                Arc::new(FixedClock(Timestamp::UNIX_EPOCH)),
            ),
            ..sweeper(&others, &others)
        };

        let heartbeat = sweeper.heartbeat();
        let running = tokio::spawn(sweeper.run(stopped));
        tokio::time::sleep(Duration::from_secs(60 * 60 + 1)).await;
        assert_eq!(heartbeat.alive(), Ok(()), "it goes round");
        stop.send_replace(true);
        running.await.unwrap();

        assert!(heartbeat.alive().is_err(), "it has ended");
        assert_eq!(emails.batches(), 61, "as it starts, then each minute");
        assert_eq!(
            others.batches(),
            4,
            "as it starts and after an hour, in the outbox and among the dead jobs"
        );
    }

    /// A sweeper of the outbox and the dead jobs, and of unique keys and
    /// erasures, that there are none of.
    fn sweeper(outbox: &Arc<FullBatches>, dead_jobs: &Arc<FullBatches>) -> Sweeper {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        Sweeper {
            tokens: None,
            notifications: DeleteOldNotifications::new(
                outbox.clone(),
                clock.clone(),
                TimeDelta::days(30),
            ),
            dead_jobs: DeleteOldDeadJobs::new(
                dead_jobs.clone(),
                &JobCatalog::default(),
                clock.clone(),
                TimeDelta::days(90),
            ),
            unique_keys: DeleteExpiredKeys::new(
                Arc::new(InMemoryUniqueKeys::default()),
                clock.clone(),
            ),
            erasures: DeleteEndedErasures::new(
                Arc::new(InMemoryUserRepository::default()),
                std::time::Duration::from_secs(60),
            ),
            project: Vec::new(),
            unused_contents: Some(unused_contents(Arc::new(FakeJobs::new()))),
            overdue_emails: RequeueOverdueEmails::new(
                outbox.clone(),
                Arc::new(FakeJobs::new()),
                clock,
            ),
            keys: Vec::new(),
            heartbeat: Heartbeat::new("the search for overdue emails", REQUEUE_STALL),
        }
    }

    /// The files module's daily sweep of an empty store, at
    /// 2026-12-29T10:00:00Z, which queues its passes in `jobs`.
    fn unused_contents(jobs: Arc<FakeJobs>) -> SweepUnusedContent {
        SweepUnusedContent::new(
            Arc::new(InMemoryFileRepository::default()),
            Arc::new(InMemoryBlobStore::default()),
            jobs,
            Arc::new(FakeFeatures::off()),
            Arc::new(FixedClock("2026-12-29T10:00:00Z".parse().unwrap())),
            TimeDelta::days(1),
        )
    }

    #[tokio::test]
    async fn each_sweep_has_the_next_days_sweep_of_unused_contents_queued_once() {
        let (_stop, stopped) = watch::channel(false);
        let none = FullBatches::empty();
        let jobs = Arc::new(FakeJobs::new());
        let sweeper = Sweeper {
            unused_contents: Some(unused_contents(jobs.clone())),
            ..sweeper(&none, &none)
        };

        sweeper.sweep(&stopped).await;
        sweeper.sweep(&stopped).await;

        let queued: Vec<_> = jobs
            .enqueued()
            .iter()
            .map(|job| (job.kind(), job.run_at()))
            .collect();
        assert_eq!(
            queued,
            [(
                files_domain::jobs::SWEEP_UNUSED_CONTENT,
                Some("2026-12-30T00:00:00Z".parse().unwrap())
            )]
        );
    }

    /// Its feature is gone with the module, so nobody could stop it.
    #[tokio::test]
    async fn no_sweep_of_unused_contents_is_queued_while_the_files_module_is_off() {
        let queued = async |off| {
            let settings = Settings {
                off,
                ..Settings::for_tests()
            };
            let with = InMemory {
                settings,
                ..InMemory::default()
            };
            let modules = program().build().in_memory(with).await;
            let sweeper = Sweeper::new(&modules.expect("the modules start"));
            sweeper.unused_contents.is_some()
        };
        let none = OffModules::default();

        assert!(queued(none.clone()).await);
        for is in [Off::NeverRan, Off::RanBefore] {
            assert!(!queued(none.clone().and("files", is)).await, "{is:?}");
        }
    }

    #[tokio::test]
    async fn a_sweep_asked_to_stop_queues_no_sweep_of_unused_contents() {
        let (stop, stopped) = watch::channel(false);
        stop.send_replace(true);
        let none = FullBatches::empty();
        let jobs = Arc::new(FakeJobs::new());
        let sweeper = Sweeper {
            unused_contents: Some(unused_contents(jobs.clone())),
            ..sweeper(&none, &none)
        };

        sweeper.sweep(&stopped).await;

        assert!(jobs.enqueued().is_empty());
    }

    #[tokio::test]
    async fn a_sweep_of_unused_contents_that_cannot_be_queued_is_logged() {
        let traced = TracedErrors::start();
        let (_stop, stopped) = watch::channel(false);
        let none = FullBatches::empty();
        let sweeper = Sweeper {
            unused_contents: Some(unused_contents(Arc::new(FakeJobs::down()))),
            ..sweeper(&none, &none)
        };

        sweeper.sweep(&stopped).await;

        assert_eq!(none.batches(), 2, "the rows were swept");
        let events = traced.events();
        let messages: Vec<_> = events.iter().map(|event| event.message.as_str()).collect();
        assert_eq!(
            messages,
            ["queuing the next day's sweep of the contents that no file record names failed"]
        );
    }

    /// A store whose every batch is full, which counts the batches it is
    /// asked for, and asks the sweeper to stop during them if it is given
    /// the means. One that is `down` fails each batch instead, and in one
    /// that is `empty`, there is nothing to find.
    struct FullBatches {
        batches: AtomicU32,
        stop: Option<watch::Sender<bool>>,
        down: bool,
        empty: bool,
    }

    impl FullBatches {
        fn new(stop: Option<watch::Sender<bool>>) -> Arc<Self> {
            Arc::new(Self {
                batches: AtomicU32::new(0),
                stop,
                down: false,
                empty: false,
            })
        }

        /// A store that does not answer.
        fn down() -> Arc<Self> {
            Arc::new(Self {
                batches: AtomicU32::new(0),
                stop: None,
                down: true,
                empty: false,
            })
        }

        /// A store whose every batch is empty.
        fn empty() -> Arc<Self> {
            Arc::new(Self {
                batches: AtomicU32::new(0),
                stop: None,
                down: false,
                empty: true,
            })
        }

        fn batches(&self) -> u32 {
            self.batches.load(Ordering::SeqCst)
        }

        fn batch(&self, limit: u32) -> Result<u32, AppError> {
            self.batches.fetch_add(1, Ordering::SeqCst);
            if self.down {
                return Err(AppError::internal(std::io::Error::other(
                    "the database does not answer",
                )));
            }
            if let Some(stop) = &self.stop {
                stop.send_replace(true);
            }
            Ok(if self.empty { 0 } else { limit })
        }
    }

    #[async_trait]
    impl NotificationRepository for FullBatches {
        async fn insert(&self, _: &Notification) -> Result<(), AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn claim(
            &self,
            _: NotificationId,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Claim, AppError> {
            unreachable!("a sweep sends nothing")
        }

        async fn take_overdue(
            &self,
            _: Timestamp,
            _: Timestamp,
            limit: u32,
        ) -> Result<Vec<NotificationId>, AppError> {
            let found = self.batch(limit)?;
            Ok((0..found).map(|_| NotificationId::generate()).collect())
        }

        async fn give_back_overdue(
            &self,
            _: &[NotificationId],
            _: Timestamp,
        ) -> Result<(), AppError> {
            Ok(())
        }

        async fn update(
            &self,
            _: &Notification,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<bool, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn hold_claimed(
            &self,
            _: NotificationId,
            _: Timestamp,
            _: Timestamp,
            _: TimeDelta,
        ) -> Result<Option<DeliveryHold>, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn delete_addressed_to(
            &self,
            _: uuid::Uuid,
            _: &str,
            _: Timestamp,
        ) -> Result<u64, AppError> {
            unreachable!("a sweep deletes only what was settled")
        }

        async fn backlog(&self, _: Timestamp) -> Result<notifications_domain::Backlog, AppError> {
            unreachable!("a sweep counts nothing")
        }

        async fn latest(
            &self,
            _: &notifications_domain::WhichEmails,
            _: u32,
        ) -> Result<Vec<notifications_domain::EmailRecord>, AppError> {
            unreachable!("a sweep shows nothing")
        }

        async fn delete_settled(&self, _: Timestamp, limit: u32) -> Result<u64, AppError> {
            self.batch(limit).map(u64::from)
        }
    }

    #[async_trait]
    impl DeadJobRepository for FullBatches {
        async fn insert(&self, _: &DeadJob) -> Result<(), AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn find(&self, _: JobId) -> Result<Option<DeadJob>, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn is_dead(&self, _: JobId) -> Result<bool, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn list(&self, _: Option<&str>, _: PageRequest) -> Result<Page<DeadJob>, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn count(&self) -> Result<u64, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn delete(&self, _: JobId, _: &kernel::Change) -> Result<(), AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn forget(&self, _: &DeadJob) -> Result<bool, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn forget_retried(&self, _: &DeadJob, _: &kernel::Change) -> Result<bool, AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn delete_died_before(
            &self,
            _: Timestamp,
            _: &[&str],
            limit: u32,
        ) -> Result<u64, AppError> {
            self.batch(limit).map(u64::from)
        }
    }
}
