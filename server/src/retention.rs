//! Deleting what the modules keep past its retention period (ADR 0039).
//! Each module deletes its own rows, through a use case only the system
//! runs; the sweeper runs them, beside the other background workers.

use std::time::Duration;

use identity_application::{DeleteExpiredTokens, DeletedTokens};
use jobs_application::DeleteOldDeadJobs;
use kernel::AppError;
use notifications_application::DeleteOldNotifications;
use tokio::{sync::watch, time::MissedTickBehavior};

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
}

impl Swept {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Deletes, in every module, what is kept past its retention period: the
/// identity module's tokens that stopped working, the notifications that
/// were sent or given up on, and the dead jobs that no admin acted on.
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
}

impl Sweeper {
    pub fn new(modules: &Modules) -> Self {
        Self {
            tokens: modules.identity.delete_expired_tokens().cloned(),
            notifications: modules.notifications.delete_old.clone(),
            dead_jobs: modules.jobs.delete_old_dead_jobs.clone(),
        }
    }

    /// Sweeps every [`SWEEP_INTERVAL`] until `shutdown` turns true, then
    /// stops after the batch in hand.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let mut interval = tokio::time::interval(SWEEP_INTERVAL);
        interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => {}
                _ = shutdown.changed() => break,
            }
            self.sweep(&shutdown).await;
        }
        tracing::info!("retention sweeper stopped");
    }

    /// Deletes a batch at a time from each module, until none has a full
    /// batch left or `shutdown` turns true. A module that fails is logged,
    /// and the others are swept all the same; the next sweep tries again.
    pub async fn sweep(&self, shutdown: &watch::Receiver<bool>) -> Swept {
        let mut swept = Swept::default();
        if let Some(tokens) = &self.tokens {
            let result = drain(
                shutdown,
                || tokens.execute(),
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
            || self.notifications.execute(),
            |batch: &u64| *batch >= u64::from(DeleteOldNotifications::BATCH_SIZE),
            |batch| swept.notifications += batch,
        )
        .await;
        failed("notifications", result);
        let result = drain(
            shutdown,
            || self.dead_jobs.execute(),
            |batch: &u64| *batch >= u64::from(DeleteOldDeadJobs::BATCH_SIZE),
            |batch| swept.dead_jobs += batch,
        )
        .await;
        failed("jobs", result);

        if !swept.is_empty() {
            tracing::info!(
                identity.refresh_tokens = swept.tokens.refresh_tokens,
                identity.one_time_tokens = swept.tokens.link_tokens,
                identity.client_secrets = swept.tokens.client_secrets,
                notifications.notifications = swept.notifications,
                jobs.dead_jobs = swept.dead_jobs,
                "deleted rows kept past their retention period"
            );
        }
        swept
    }
}

/// Runs `batch` until one is not `full`, `shutdown` turns true or it fails,
/// and hands each batch's count to `add`.
async fn drain<T, F>(
    shutdown: &watch::Receiver<bool>,
    mut batch: impl FnMut() -> F,
    full: impl Fn(&T) -> bool,
    mut add: impl FnMut(T),
) -> Result<(), AppError>
where
    F: Future<Output = Result<T, AppError>>,
{
    while !*shutdown.borrow() {
        let deleted = batch().await?;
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
        tracing::error!(module, error = ?err, "deleting rows past their retention period failed");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use kernel::AppError;
    use tokio::sync::watch;

    use super::drain;

    #[tokio::test]
    async fn drains_while_batches_are_full() {
        let (_stop, stopped) = watch::channel(false);
        let batches = AtomicU32::new(0);
        let mut total = 0;

        let result = drain(
            &stopped,
            || {
                let earlier = batches.fetch_add(1, Ordering::SeqCst);
                async move { Ok::<_, AppError>(if earlier < 2 { 10 } else { 3 }) }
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
    async fn starts_no_batch_when_already_stopped() {
        let (_stop, stopped) = watch::channel(true);
        let mut calls = 0;
        let mut total = 0;

        drain(
            &stopped,
            || {
                calls += 1;
                async { Ok::<_, AppError>(10) }
            },
            |batch: &u32| *batch == 10,
            |batch| total += batch,
        )
        .await
        .unwrap();

        assert_eq!(calls, 0);
        assert_eq!(total, 0);
    }

    #[tokio::test]
    async fn counts_the_batch_in_hand_when_asked_to_stop() {
        let (stop, stopped) = watch::channel(false);
        let mut calls = 0;
        let mut total = 0;

        drain(
            &stopped,
            || {
                calls += 1;
                async {
                    stop.send_replace(true);
                    Ok::<_, AppError>(10)
                }
            },
            |batch: &u32| *batch == 10,
            |batch| total += batch,
        )
        .await
        .unwrap();

        assert_eq!(calls, 1);
        assert_eq!(total, 10);
    }

    #[tokio::test]
    async fn stops_at_the_first_failure() {
        let (_stop, stopped) = watch::channel(false);
        let mut batches = 0;

        let result = drain(
            &stopped,
            || async { Err::<u32, _>(AppError::internal("the database does not answer")) },
            |_: &u32| true,
            |_| batches += 1,
        )
        .await;

        assert!(result.is_err());
        assert_eq!(batches, 0);
    }
}
