//! What only Postgres can show: its table of changes refuses to have a
//! record edited or removed (ADR 0046). Ignored by default, like the
//! contract's Postgres run.

use sqlx::PgPool;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    #[sqlx::test(migrator = "identity_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn records_of_changes_are_never_edited_or_removed(pool: PgPool) {
        platform::testing::changes_refuse_edits(&pool, "identity.changes").await;
    }
}
