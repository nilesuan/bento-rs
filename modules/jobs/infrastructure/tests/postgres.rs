//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), a job and its unique key end
//! together, and what becomes of a key when the database does not answer
//! (ADR 0086). Ignored by default, like the contract's Postgres run.

use std::time::Duration;

use jobs_domain::{JobId, JobQueue, QueuedJob, UniqueKey, UniqueKeys};
use jobs_infrastructure::{PgJobQueue, PgUniqueKeys};
use kernel::{Clock, ErrorKind, SystemClock, TimeDelta};
use sqlx::{PgPool, PgTransaction};

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "jobs.changes").await;
    }

    const SWEEP: &str = "reports:Sweep";

    /// Else a key could stay with a job that is gone, when an instance stops
    /// between the two or only the answer to the first is lost.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_job_takes_its_key_with_it_when_it_leaves_the_queue(pool: PgPool) {
        let (queue, keys) = (
            PgJobQueue::new(pool.clone()),
            PgUniqueKeys::new(pool.clone()),
        );
        let key = UniqueKey::of("reports/1");
        let (job, other) = (JobId::generate(), JobId::generate());
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);
        for (kind, holder) in [(SWEEP, job), ("reports:Build", other)] {
            let taken = keys.take(kind, key, holder, now, until).await;
            assert_eq!(taken.expect("take"), holder);
        }
        let queued = QueuedJob::new(job, SWEEP, "{}", now, now, None).with_unique_key(Some(key));
        queue.push(&queued).await.expect("push");
        let claimed = queue.claim(now, until, 1).await.expect("claim");

        assert!(queue.complete(&claimed[0]).await.expect("complete"));

        let held: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT job_id FROM jobs.unique_keys")
            .fetch_all(&pool)
            .await
            .expect("the keys");
        assert_eq!(held, [other.as_uuid()], "only another kind's");
    }

    /// Leaves the database's writes to the unique keys without an answer,
    /// until this is rolled back. A write that was given up on meanwhile is
    /// then lost: it waits for the table before it is prepared.
    const LOSES_WRITES: &str = "LOCK TABLE jobs.unique_keys IN SHARE MODE";

    /// As [`LOSES_WRITES`], but a write that was given up on goes through in
    /// the end: it waits for a key's row, once it runs.
    const LOSES_ANSWERS: &str = "SELECT id FROM jobs.unique_keys FOR UPDATE";

    async fn silence(pool: &PgPool, lock: &'static str) -> PgTransaction<'static> {
        let mut silence = pool.begin().await.expect("begin");
        sqlx::query(lock).execute(&mut *silence).await.expect(lock);
        silence
    }

    /// A worker keeps the keys of the jobs it claimed before it runs any,
    /// so a statement that never ends would stop it for good.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_key_that_could_not_be_kept_in_seconds_is_kept_once_the_database_answers(
        pool: PgPool,
    ) {
        let keys = PgUniqueKeys::new(pool.clone());
        let (key, first, second) = (
            UniqueKey::of("reports/1"),
            JobId::generate(),
            JobId::generate(),
        );
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);
        let taken = keys.take(SWEEP, key, first, now, until).await;
        assert_eq!(taken.expect("take"), first);

        let silence = silence(&pool, LOSES_WRITES).await;
        let held = [(SWEEP, key, first)];
        let kept = tokio::time::timeout(Duration::from_secs(10), keys.refresh(&held, until)).await;
        let err = kept.expect("it ends").expect_err("no answer");
        assert_eq!(err.kind(), ErrorKind::Internal);
        silence.rollback().await.expect("rollback");

        // It waits until the first job's key says that this job is queued.
        let holder = keys.take(SWEEP, key, second, now, until).await;
        assert_eq!(holder.expect("take"), first);
    }

    /// Else a job that has ended would hold back its dispatches for an hour.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_key_that_could_not_be_released_is_free_once_the_database_answers(pool: PgPool) {
        let keys = PgUniqueKeys::new(pool.clone());
        let (key, first, second) = (
            UniqueKey::of("reports/1"),
            JobId::generate(),
            JobId::generate(),
        );
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);
        let taken = keys.take(SWEEP, key, first, now, until).await;
        assert_eq!(taken.expect("take"), first);

        let silence = silence(&pool, LOSES_WRITES).await;
        let released = keys.release(SWEEP, key, first).await;
        released.expect_err("no answer");
        silence.rollback().await.expect("rollback");

        let holder = keys.take(SWEEP, key, second, now, until).await;
        assert_eq!(holder.expect("take"), second);
    }

    /// Else it would be held, for a minute, by a job that is never queued.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_key_taken_by_a_statement_whose_answer_was_lost_is_freed_again(pool: PgPool) {
        let keys = PgUniqueKeys::new(pool.clone());
        let (key, first, second) = (
            UniqueKey::of("reports/1"),
            JobId::generate(),
            JobId::generate(),
        );
        let now = SystemClock.now();
        let (before, until) = (now - TimeDelta::hours(1), now + TimeDelta::hours(1));
        // A key that expired, for the row that the next take waits for.
        let expired = keys.take(SWEEP, key, JobId::generate(), before, now).await;
        expired.expect("take");

        let silence = silence(&pool, LOSES_ANSWERS).await;
        let taken = keys.take(SWEEP, key, first, now, until).await;
        taken.expect_err("no answer");
        silence.rollback().await.expect("rollback");

        let holder = keys.take(SWEEP, key, second, now, until).await;
        assert_eq!(holder.expect("take"), second);
    }
}
