//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046), and while somebody locks the
//! rollouts, one look at a time at one waits for them (ADR 0247). Ignored by
//! default, like the contract's Postgres run.

use features_domain::FeatureStore as _;
use features_infrastructure::PgFeatureStore;
use platform::testing::{is_a_common_read, that_waits_a_second_for_locks};
use sqlx::PgPool;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "features_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "features.changes").await;
    }

    #[sqlx::test(migrator = "features_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn each_table_says_whose_rows_it_holds(pool: PgPool) {
        let tables = features_infrastructure::TABLES;
        platform::testing::tables_are_listed(&pool, "features", tables).await;
    }

    /// Each request that needs a feature makes it, one for each feature.
    #[sqlx::test(migrator = "features_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn whether_a_feature_is_on_is_a_common_read(pool: PgPool) {
        let store = PgFeatureStore::new(that_waits_a_second_for_locks(&pool));

        is_a_common_read(&pool, "features.rollouts", async || {
            store.find("orders:Reorder").await
        })
        .await;
    }
}
