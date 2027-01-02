//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046). Ignored by default, like the
//! contract's Postgres run.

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
}
