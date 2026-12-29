//! What `docs/product/runbook.md` gives an operator to run does what it says.
//! Ignored by default, like the contracts' Postgres runs.

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use std::time::Duration;

    use platform::database::MIGRATION_LOCK;
    use sqlx::{AssertSqlSafe, PgConnection, PgPool, Row as _};

    /// The pid of `connection`'s session.
    async fn pid(connection: &mut PgConnection) -> i32 {
        sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(connection)
            .await
            .expect("Postgres names the session")
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn rb_01s_query_names_the_session_that_holds_the_migration_lock_and_no_other(
        pool: PgPool,
    ) {
        // RB-01 step 3, as the runbook gives it.
        let runbook = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/product/runbook.md"
        ))
        .expect("the runbook can be read");
        let query = runbook
            .split('`')
            .find(|code| code.starts_with("SELECT a.pid") && code.contains("pg_locks"))
            .expect("RB-01 gives the query that names the process a migration waits for");

        // One session holds the lock, as another process that migrates does.
        let mut holder = pool.acquire().await.expect("a session");
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(&mut *holder)
            .await
            .expect("the lock is free");
        // Another holds the lock on the two `int4` keys that `pg_locks` shows
        // in the same columns, which blocks no one that migrates.
        let [high, low] = [MIGRATION_LOCK >> 32, MIGRATION_LOCK & 0xffff_ffff]
            .map(|half| i32::try_from(half).expect("a half that has no sign"));
        let mut lookalike = pool.acquire().await.expect("a session");
        sqlx::query("SELECT pg_advisory_lock($1, $2)")
            .bind(high)
            .bind(low)
            .execute(&mut *lookalike)
            .await
            .expect("another lock");
        // A third waits for the lock within a statement, as sqlx would.
        let mut waiter = pool.acquire().await.expect("a session");
        let waiter_pid = pid(&mut waiter).await;
        let mut operator = pool.acquire().await.expect("a session");

        let waiting = sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(&mut *waiter);
        let asking = async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT FROM pg_locks WHERE pid = $1 AND NOT granted)",
            )
            .bind(waiter_pid)
            .fetch_one(&mut *operator)
            .await
            .expect("Postgres lists its locks")
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let named: Vec<i32> = sqlx::query(AssertSqlSafe(query))
                .fetch_all(&mut *operator)
                .await
                .expect("RB-01's query runs")
                .iter()
                .map(|row| row.get("pid"))
                .collect();
            // The holder is done: the waiter takes its turn.
            sqlx::query("SELECT pg_advisory_unlock_all()")
                .execute(&mut *holder)
                .await
                .expect("the lock is given back");
            named
        };
        let (waited, named) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(waiting, asking)
        })
        .await
        .expect("the waiter takes the lock once it is free");
        waited.expect("the lock, in its turn");

        assert_eq!(named, [pid(&mut holder).await], "{query}");
    }
}
