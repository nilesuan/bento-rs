//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), and a statement on the unique keys
//! that it does not answer fails (ADR 0086). Ignored by default, like the
//! contract's Postgres run.

use std::time::Duration;

use jobs_domain::{JobId, UniqueKey, UniqueKeys};
use jobs_infrastructure::PgUniqueKeys;
use kernel::{Clock, ErrorKind, SystemClock, TimeDelta};
use sqlx::PgPool;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "jobs.changes").await;
    }

    /// A worker keeps the keys of the jobs it claimed before it runs any,
    /// so a statement that never ends would stop it for good.
    #[sqlx::test(migrator = "jobs_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_statement_on_the_keys_that_gets_no_answer_fails_within_seconds(pool: PgPool) {
        let keys = PgUniqueKeys::new(pool.clone());
        let (key, job) = (UniqueKey::of("reports/1"), JobId::generate());
        let held = [("reports:Sweep", key, job)];
        let now = SystemClock.now();
        let until = now + TimeDelta::hours(1);
        keys.take("reports:Sweep", key, job, now, until)
            .await
            .expect("take");
        let mut lock = pool.begin().await.expect("begin");
        sqlx::query("SELECT id FROM jobs.unique_keys FOR UPDATE")
            .execute(&mut *lock)
            .await
            .expect("lock the key's row");

        let kept = tokio::time::timeout(Duration::from_secs(10), keys.refresh(&held, until)).await;

        let err = kept.expect("it ends").expect_err("the row is locked");
        assert_eq!(err.kind(), ErrorKind::Internal);
        lock.rollback().await.expect("rollback");
        keys.refresh(&held, until).await.expect("answered again");
    }
}
