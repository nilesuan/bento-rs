//! Deleting what the modules keep past its retention period (ADR 0039).
//! Each module deletes its own rows, through a use case only the system
//! runs; the sweeper runs them, beside the other background workers.

use std::{error::Error as _, time::Duration};

use identity_application::{DeleteExpiredTokens, DeletedTokens};
use jobs_application::DeleteOldDeadJobs;
use kernel::AppError;
use notifications_application::DeleteOldNotifications;
use tokio::{sync::watch, time::MissedTickBehavior};
use users_application::DeleteEndedErasures;

use crate::Modules;

/// How often each instance sweeps, the first time as it starts.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(60 * 60);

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
#[derive(Clone)]
pub struct Sweeper {
    /// `None` when an identity provider keeps the accounts.
    tokens: Option<DeleteExpiredTokens>,
    notifications: DeleteOldNotifications,
    dead_jobs: DeleteOldDeadJobs,
    erasures: DeleteEndedErasures,
}

impl Sweeper {
    pub fn new(modules: &Modules) -> Self {
        Self {
            tokens: modules.identity.delete_expired_tokens().cloned(),
            notifications: modules.notifications.delete_old.clone(),
            dead_jobs: modules.jobs.delete_old_dead_jobs.clone(),
            erasures: modules.users.delete_ended_erasures.clone(),
        }
    }

    /// Sweeps every [`SWEEP_INTERVAL`] until `shutdown` turns true, then
    /// stops after the batch in hand.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let mut interval = tokio::time::interval(SWEEP_INTERVAL);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        while !*shutdown.borrow() {
            tokio::select! {
                _ = interval.tick() => {}
                _ = shutdown.changed() => break,
            }
            self.sweep(&shutdown).await;
        }
        tracing::info!("retention sweeper stopped");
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
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    use async_trait::async_trait;
    use jobs_application::DeleteOldDeadJobs;
    use jobs_domain::{DeadJob, DeadJobRepository, JobCatalog, JobId};
    use kernel::{
        AppError, Clock, Page, PageRequest, SystemClock, TimeDelta, Timestamp,
        testing::TracedErrors,
    };
    use notifications_application::DeleteOldNotifications;
    use notifications_domain::{
        DeliveryHold, Notification, NotificationId, NotificationRepository,
    };
    use tokio::sync::watch;
    use users_application::DeleteEndedErasures;
    use users_infrastructure::InMemoryUserRepository;

    use super::{Sweeper, Swept, drain};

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
            std::time::Duration::from_secs(1),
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
                clock,
                TimeDelta::days(90),
            ),
            erasures: DeleteEndedErasures::new(
                Arc::new(InMemoryUserRepository::default()),
                std::time::Duration::from_secs(60),
            ),
        }
    }

    /// A store whose every batch is full, which counts the batches it is
    /// asked for, and asks the sweeper to stop during them if it is given
    /// the means. One that is `down` fails each batch instead.
    struct FullBatches {
        batches: AtomicU32,
        stop: Option<watch::Sender<bool>>,
        down: bool,
    }

    impl FullBatches {
        fn new(stop: Option<watch::Sender<bool>>) -> Arc<Self> {
            Arc::new(Self {
                batches: AtomicU32::new(0),
                stop,
                down: false,
            })
        }

        /// A store that does not answer.
        fn down() -> Arc<Self> {
            Arc::new(Self {
                batches: AtomicU32::new(0),
                stop: None,
                down: true,
            })
        }

        fn batches(&self) -> u32 {
            self.batches.load(Ordering::SeqCst)
        }

        fn delete_batch(&self, limit: u32) -> Result<u64, AppError> {
            self.batches.fetch_add(1, Ordering::SeqCst);
            if self.down {
                return Err(AppError::internal(std::io::Error::other(
                    "the database does not answer",
                )));
            }
            if let Some(stop) = &self.stop {
                stop.send_replace(true);
            }
            Ok(u64::from(limit))
        }
    }

    #[async_trait]
    impl NotificationRepository for FullBatches {
        async fn insert(&self, _: &Notification) -> Result<(), AppError> {
            unreachable!("a sweep only deletes")
        }

        async fn claim_due(
            &self,
            _: Timestamp,
            _: Timestamp,
            _: u32,
        ) -> Result<Vec<Notification>, AppError> {
            unreachable!("a sweep only deletes")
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

        async fn delete_settled(&self, _: Timestamp, limit: u32) -> Result<u64, AppError> {
            self.delete_batch(limit)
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
            self.delete_batch(limit)
        }
    }
}
