//! What the server does on a timer, beside the job worker: deleting what
//! the modules keep past its retention period (ADR 0039), and queuing a job
//! for each email that no job has sent (ADR 0103). Each module does so with
//! its own rows, through a use case only the system runs; the sweeper runs
//! them.

use std::{error::Error as _, time::Duration};

use identity_application::{DeleteExpiredTokens, DeletedTokens};
use jobs_application::DeleteOldDeadJobs;
use kernel::AppError;
use notifications_application::{DeleteOldNotifications, RequeueOverdueEmails};
use tokio::{
    sync::watch,
    time::{Interval, MissedTickBehavior},
};
use users_application::DeleteEndedErasures;

use crate::{Heartbeat, Modules};

/// How often each instance deletes what is past its retention period, the
/// first time as it starts.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// How often each instance looks for emails that no job has sent, the first
/// time as it starts.
pub const REQUEUE_INTERVAL: Duration = Duration::from_secs(60);

/// How long the search for those emails may go without going round before
/// it counts as stuck. It goes round at each batch: one waits for the
/// database, then queues [`RequeueOverdueEmails::BATCH_SIZE`] jobs, within
/// [`ENQUEUE_TIMEOUT`](crate::jobs::ENQUEUE_TIMEOUT) each, which takes 5
/// minutes at most, and the next follows at once or a
/// [`REQUEUE_INTERVAL`] later.
pub const REQUEUE_STALL: Duration = Duration::from_secs(10 * 60);

/// What one sweep deleted, by table. Counts only: nothing the rows held is
/// recorded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Swept {
    /// Refresh tokens, email links' tokens and client secrets.
    pub tokens: DeletedTokens,
    pub notifications: u64,
    pub dead_jobs: u64,
    /// The records of users' erasures that ended long enough ago that their
    /// ids are no longer refused.
    pub erasures: u64,
}

impl Swept {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Deletes, in every module, what is kept past its retention period: the
/// identity module's tokens that stopped working, the notifications that
/// were sent or given up on, the dead jobs that no admin acted on, and the
/// records of users' erasures that ended long enough ago (ADR 0094).
///
/// Each instance runs one, every [`SWEEP_INTERVAL`]. Each use case deletes
/// a bounded batch of rows that no other instance holds, and the sweeper
/// runs it again while its batch is full, so instances that sweep at once
/// share the work rather than wait for each other.
///
/// In the same way, every [`REQUEUE_INTERVAL`], it has a job queued for each
/// email that is overdue: see [`RequeueOverdueEmails`].
#[derive(Clone)]
pub struct Sweeper {
    /// `None` when an identity provider keeps the accounts.
    tokens: Option<DeleteExpiredTokens>,
    notifications: DeleteOldNotifications,
    dead_jobs: DeleteOldDeadJobs,
    erasures: DeleteEndedErasures,
    overdue_emails: RequeueOverdueEmails,
    /// Of the search for overdue emails.
    heartbeat: Heartbeat,
}

impl Sweeper {
    pub fn new(modules: &Modules) -> Self {
        Self {
            tokens: modules.identity.delete_expired_tokens().cloned(),
            notifications: modules.notifications.delete_old.clone(),
            dead_jobs: modules.jobs.delete_old_dead_jobs.clone(),
            erasures: modules.users.delete_ended_erasures.clone(),
            overdue_emails: modules.notifications.requeue_overdue.clone(),
            heartbeat: Heartbeat::new("the search for overdue emails", REQUEUE_STALL),
        }
    }

    /// What the search for overdue emails beats at each batch: `bento
    /// work`'s liveness reads it. An email whose job is lost depends on that
    /// search. The deletions have no heartbeat: nothing waits for them.
    pub fn heartbeat(&self) -> Heartbeat {
        self.heartbeat.clone()
    }

    /// Sweeps every [`SWEEP_INTERVAL`], and looks for overdue emails every
    /// [`REQUEUE_INTERVAL`], until `shutdown` turns true. It then stops once
    /// the batch it is deleting has gone, and the job it is queuing is in
    /// the queue, or has taken [`ENQUEUE_TIMEOUT`] without getting there.
    /// The two run side by side, so that a long sweep holds up no email.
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
        tokio::join!(sweeps, requeues);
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

    /// Deletes a batch at a time from each module, until none has a full
    /// batch left. Once `shutdown` is true it starts no other batch, in
    /// this module or the next, and returns what the batches it finished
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
                },
            )
            .await;
            failed("identity", result);
        }
        let result = drain(
            shutdown,
            || async { self.notifications.execute().await.map_err(|err| (0, err)) },
            |batch: &u64| *batch >= u64::from(DeleteOldNotifications::BATCH_SIZE),
            |batch| swept.notifications += batch,
        )
        .await;
        failed("notifications", result);
        let result = drain(
            shutdown,
            || async { self.dead_jobs.execute().await.map_err(|err| (0, err)) },
            |batch: &u64| *batch >= u64::from(DeleteOldDeadJobs::BATCH_SIZE),
            |batch| swept.dead_jobs += batch,
        )
        .await;
        failed("jobs", result);
        let result = drain(
            shutdown,
            || async { self.erasures.execute().await.map_err(|err| (0, err)) },
            |batch: &u64| *batch >= u64::from(DeleteEndedErasures::BATCH_SIZE),
            |batch| swept.erasures += batch,
        )
        .await;
        failed("users", result);

        if !swept.is_empty() {
            tracing::info!(
                identity.refresh_tokens = swept.tokens.refresh_tokens,
                identity.one_time_tokens = swept.tokens.link_tokens,
                identity.client_secrets = swept.tokens.client_secrets,
                notifications.notifications = swept.notifications,
                jobs.dead_jobs = swept.dead_jobs,
                users.erasures = swept.erasures,
                "deleted rows kept past their retention period"
            );
        }
        swept
    }
}

/// Says when to do something again, until it is time to stop.
struct Timer {
    interval: Interval,
    shutdown: watch::Receiver<bool>,
}

impl Timer {
    /// Ticks at once, then every `period`, until `shutdown` turns true.
    fn every(period: Duration, shutdown: &watch::Receiver<bool>) -> Self {
        let mut interval = tokio::time::interval(period);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Self {
            interval,
            shutdown: shutdown.clone(),
        }
    }

    /// Waits for the next tick. False when it is time to stop instead.
    async fn tick(&mut self) -> bool {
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

fn failed(module: &'static str, result: Result<(), AppError>) {
    if let Err(err) = result {
        tracing::error!(
            module,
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
            atomic::{AtomicU32, Ordering},
        },
        time::Duration,
    };

    use async_trait::async_trait;
    use jobs_application::DeleteOldDeadJobs;
    use jobs_domain::{DeadJob, DeadJobRepository, JobCatalog, JobId};
    use kernel::{
        AppError, Clock, FixedClock, Jobs, NewJob, Page, PageRequest, SystemClock, TimeDelta,
        Timestamp,
        testing::{FakeJobs, TracedErrors},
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

    use super::{REQUEUE_INTERVAL, REQUEUE_STALL, Sweeper, Swept, drain};
    use crate::{Heartbeat, jobs::ENQUEUE_TIMEOUT};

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

    /// A sweeper of the outbox and the dead jobs, and of erasures that
    /// there are none of.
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
            erasures: DeleteEndedErasures::new(
                Arc::new(InMemoryUserRepository::default()),
                std::time::Duration::from_secs(60),
            ),
            overdue_emails: RequeueOverdueEmails::new(
                outbox.clone(),
                Arc::new(FakeJobs::new()),
                clock,
            ),
            heartbeat: Heartbeat::new("the search for overdue emails", REQUEUE_STALL),
        }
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
