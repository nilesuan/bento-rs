use std::sync::Arc;

use chrono::TimeDelta;
use jobs_domain::{DeadJobRepository, JobCatalog};
use kernel::{AppError, Clock};

/// Forgets the dead jobs that died more than the retention period ago
/// (`JOBS_DEAD_RETENTION_DAYS`, 90 days by default) without an admin
/// retrying or deleting them (ADR 0039). A job that died again since an
/// admin retried it counts from its latest death. A dead job of a kind
/// that is [`never_swept`](kernel::JobKind::never_swept), such as the
/// erasure of a deleted user's data, waits for an admin however long that
/// takes (ADR 0042).
///
/// Each run forgets at most [`Self::BATCH_SIZE`], so that no statement
/// holds its locks for long; `server` runs it again while a batch is full,
/// and every hour. Only the system runs it, so it takes no actor (ADR
/// 0033). Several instances may run it at once: each forgets other jobs.
#[derive(Clone)]
pub struct DeleteOldDeadJobs {
    dead: Arc<dyn DeadJobRepository>,
    /// The kinds whose dead jobs wait for an admin however long that takes.
    kept: Vec<&'static str>,
    clock: Arc<dyn Clock>,
    retention: TimeDelta,
}

impl DeleteOldDeadJobs {
    /// The most dead jobs that a run forgets.
    pub const BATCH_SIZE: u32 = 1000;

    /// `catalog` says which kinds are never swept.
    pub fn new(
        dead: Arc<dyn DeadJobRepository>,
        catalog: &JobCatalog,
        clock: Arc<dyn Clock>,
        retention: TimeDelta,
    ) -> Self {
        let kept = catalog
            .kinds()
            .iter()
            .filter(|kind| kind.is_never_swept())
            .map(|kind| kind.name())
            .collect();
        Self {
            dead,
            kept,
            clock,
            retention,
        }
    }

    /// Returns how many dead jobs it forgot.
    pub async fn execute(&self) -> Result<u64, AppError> {
        self.dead
            .delete_died_before(
                self.clock.now() - self.retention,
                &self.kept,
                Self::BATCH_SIZE,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use kernel::{Actor, AppError};
    use uuid::Uuid;

    use crate::testing::{ERASE_USER_DATA, Jobs, at, kill, kill_one_of};

    const RETENTION: TimeDelta = TimeDelta::days(90);

    /// Runs the sweep once, at `seconds`.
    async fn sweep(jobs: &Jobs, seconds: i64) -> u64 {
        jobs.at(at(seconds))
            .delete_old_dead_jobs
            .execute()
            .await
            .unwrap()
    }

    async fn is_dead(jobs: &Jobs, id: Uuid) -> bool {
        jobs.at(at(0))
            .get_dead_job
            .execute(&Actor::system(), id)
            .await
            .is_ok()
    }

    #[tokio::test]
    async fn a_dead_job_waits_for_an_admin_for_the_retention_period() {
        let jobs = Jobs::new();
        let older = kill(&jobs, at(0)).await;
        let newer = kill(&jobs, at(60)).await;
        let retention = RETENTION.num_seconds();

        assert_eq!(sweep(&jobs, retention).await, 0);
        assert_eq!(sweep(&jobs, retention + 1).await, 1);
        assert!(!is_dead(&jobs, older).await, "the first to die goes first");
        assert!(is_dead(&jobs, newer).await);
        assert_eq!(sweep(&jobs, retention + 61).await, 1);
        assert!(jobs.dead_jobs().await.is_empty());
    }

    #[tokio::test]
    async fn a_dead_job_of_a_kind_never_swept_waits_for_an_admin_however_long() {
        let jobs = Jobs::new();
        let erasure = kill_one_of(&jobs, ERASE_USER_DATA, at(0)).await;
        let other = kill(&jobs, at(60)).await;
        let ten_years = TimeDelta::days(3650).num_seconds();

        assert_eq!(sweep(&jobs, ten_years).await, 1, "only the other");
        assert!(!is_dead(&jobs, other).await);
        assert!(is_dead(&jobs, erasure).await, "it waits for an admin");
        jobs.at(at(ten_years))
            .delete_dead_job
            .execute(&Actor::system(), erasure)
            .await
            .unwrap();
        assert!(jobs.dead_jobs().await.is_empty(), "who deletes it");
    }

    #[tokio::test]
    async fn a_job_that_died_again_counts_from_its_latest_death() {
        let jobs = Jobs::new();
        let id = kill(&jobs, at(0)).await;
        let later = at(RETENTION.num_seconds() - 10);
        jobs.at(later)
            .retry_dead_job
            .execute(&Actor::system(), id)
            .await
            .unwrap();
        let claims = jobs.at(later).claim_jobs.execute(10).await.unwrap();
        let gone = AppError::not_found("files.not_found", "no file has that id");
        jobs.at(later)
            .finish_job
            .execute(&claims[0], Err(gone))
            .await
            .unwrap();

        assert_eq!(sweep(&jobs, RETENTION.num_seconds() + 1).await, 0);
        assert!(is_dead(&jobs, id).await);
    }
}
