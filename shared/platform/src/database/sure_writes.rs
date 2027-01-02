//! Writes that a lock of a few seconds must not lose.

use std::{fmt, sync::Arc, time::Duration};

use kernel::AppError;
use sqlx::{Postgres, postgres::PgArguments, query::Query};
use tokio::time::{Instant, sleep};

use super::{
    Connections,
    gate::{Ended, Gate, LOOK_AGAIN, is_locked, waited_for_a_lock},
};

/// The writes to one table that other work hangs on: lost, a job that is done
/// would run again, and an account that was just made would get no email. So
/// they outlast a lock of a few seconds (ADR 0247).
///
/// A migration that changes the table waits 5 seconds for its own lock, with
/// every later statement behind it, and a statement gives up after
/// [`LOCK_WAIT`](super::LOCK_WAIT). These try again, for
/// [`LONGEST`](Self::LONGEST), and take one connection between them: once one
/// has given up, one at a time tries, and the others wait for their turn
/// without a connection. The first that gets through, as soon as the lock is
/// gone, opens the way for all.
///
/// Only for a statement that waits for its table, and hardly ever for a row:
/// what one finds goes for the others. While somebody holds the row that one
/// of them needs, the others may wait for [`LOCK_WAIT`](super::LOCK_WAIT) too,
/// and no longer.
///
/// Cloning is cheap: clones are the writes to one table.
#[derive(Clone)]
pub struct SureWrites(Arc<Shared>);

struct Shared {
    /// What they change, as the error names it.
    what: &'static str,
    gate: Gate,
}

impl SureWrites {
    /// How long one goes on trying.
    pub const LONGEST: Duration = Duration::from_secs(8);

    /// `what` they change is the subject of a sentence, such as "the job
    /// queue".
    pub fn new(what: &'static str) -> Self {
        let gate = Gate::default();
        Self(Arc::new(Shared { what, gate }))
    }

    /// Runs the `statement` that it asks for on one of `connections`, and
    /// returns how many rows it wrote. It asks for it again after each try that
    /// gave up, which has changed nothing.
    pub async fn write<'q>(
        &self,
        connections: Connections<'_>,
        statement: impl Fn() -> Query<'q, Postgres, PgArguments>,
    ) -> Result<u64, AppError> {
        let until = Instant::now() + Self::LONGEST;
        loop {
            let turn = self.0.gate.connection(connections).await;
            let pause = if let Some((mut held, turn)) = turn.map_err(AppError::internal)? {
                let wrote = statement().execute(&mut *held).await;
                self.0.gate.learn(turn, Ended::of(&wrote));
                match wrote {
                    Ok(wrote) => {
                        held.done().await.map_err(AppError::internal)?;
                        return Ok(wrote.rows_affected());
                    }
                    Err(error) if waited_for_a_lock(&error) => {}
                    Err(error) => return Err(AppError::internal(error)),
                }
                // Another goes first. What this one waited for may be a row,
                // which is in no other's way.
                LOOK_AGAIN * 2
            } else {
                LOOK_AGAIN
            };
            if until <= Instant::now() {
                return Err(is_locked(self.0.what, "changed"));
            }
            sleep(pause).await;
        }
    }
}

/// What they change, and nothing of what was written.
impl fmt::Debug for SureWrites {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SureWrites").field(&self.0.what).finish()
    }
}

#[cfg(test)]
mod tests {
    // The tests are in a module named after the integration whose service
    // they need, which CI selects them by (xtask/src/integrations.rs).
    mod postgres {
        use std::error::Error as _;

        use kernel::TenantId;
        use sqlx::PgPool;
        use tokio::{task::JoinSet, time::timeout};

        use super::super::*;
        use crate::{
            busy::is_busy,
            database::{
                Database, LOCK_WAIT,
                gate::a_locked_table::{as_serve, locked, waiting},
            },
        };

        async fn write(writes: &SureWrites, serve: &Database, id: i32) -> Result<u64, AppError> {
            let insert = || sqlx::query("INSERT INTO things VALUES ($1)").bind(id);
            writes.write(serve.writer(), insert).await
        }

        async fn written(pool: &PgPool) -> i64 {
            let written = sqlx::query_scalar("SELECT count(*) FROM things WHERE id > 1");
            written.fetch_one(pool).await.expect("a count")
        }

        /// As behind a migration. Those that come meanwhile, or wait for a
        /// connection then, get through as well.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn they_outlast_a_lock_of_a_few_seconds(pool: PgPool) {
            let serve = as_serve(&pool, 2);
            let writes = SureWrites::new("what the test writes");
            let holder = locked(&pool).await;
            let mut writing = JoinSet::new();
            for id in 2..12 {
                let (writes, serve) = (writes.clone(), serve.clone());
                writing.spawn(async move { write(&writes, &serve, id).await });
                sleep(Duration::from_millis(300)).await;
            }

            sleep(Duration::from_secs(1)).await;
            holder.rollback().await.expect("the lock goes");
            let gone = Instant::now();
            for wrote in writing.join_all().await {
                assert_eq!(wrote.expect("it goes through"), 1);
            }

            let after = gone.elapsed();
            assert!(after < Duration::from_secs(1), "{after:?}");
            assert_eq!(written(&pool).await, 10, "each of them once");
        }

        /// Whoever needs another table then finds one, however long the lock
        /// lasts, and though those that wait leave.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn while_their_table_is_locked_they_take_one_connection_between_them(pool: PgPool) {
            let serve = as_serve(&pool, 3);
            let writes = SureWrites::new("what the test writes");
            let holder = locked(&pool).await;
            let first = write(&writes, &serve, 2);
            let leaves = LOCK_WAIT + LOCK_WAIT / 2;
            assert!(timeout(leaves, first).await.is_err(), "it found the lock");

            let another = |id| {
                let (writes, serve) = (writes.clone(), serve.clone());
                let leaves = if id % 2 == 0 { 1 } else { 9 } * LOCK_WAIT;
                async move { (id, timeout(leaves, write(&writes, &serve, id)).await) }
            };
            let mut writing = JoinSet::new();
            let mut waited = Vec::new();
            let until = Instant::now() + SureWrites::LONGEST + LOCK_WAIT;
            for id in 3.. {
                if until < Instant::now() {
                    break;
                }
                writing.spawn(another(id));
                let began = Instant::now();
                let other = sqlx::query("SELECT 1").execute(serve.writer()).await;
                other.expect("another table's request is answered");
                let took = began.elapsed();
                assert!(took < LOCK_WAIT / 2, "{took:?}");
                waited.push(waiting(&pool).await);
                sleep(Duration::from_millis(50)).await;
            }

            // As one that left is ended in Postgres, the next may have begun.
            let most = waited.iter().filter(|waiting| **waiting > 1).count();
            assert!(most < 5, "{waited:?}");
            holder.rollback().await.expect("the lock goes");
            let all = writing.join_all().await;
            let written = sqlx::query_scalar("SELECT id FROM things").fetch_all(&pool);
            let written: Vec<i32> = written.await.expect("the rows");
            for (id, heard) in all {
                let times = written.iter().filter(|written| **written == id).count();
                let right = match heard {
                    Ok(Ok(_)) => times == 1,
                    Ok(Err(_)) => times == 0,
                    // What one that left had asked for may still go through.
                    Err(_) => times <= 1,
                };
                assert!(right, "{id} is there {times} times, and heard {heard:?}");
            }
        }

        /// Each is a transaction then, which has to be committed.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn what_they_write_for_a_tenant_stays(pool: PgPool) {
            let serve = as_serve(&pool, 2).with_tenants();
            let acme = serve.of_tenant(TenantId::generate());
            let writes = SureWrites::new("what the test writes");
            locked(&pool).await.commit().await.expect("the table");

            let wrote = write(&writes, &acme, 2).await;

            assert_eq!(wrote.expect("nothing is in the way"), 1);
            assert_eq!(written(&pool).await, 1);
        }

        /// It looks the same from here as a lock on the table, but for the
        /// next that tries.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn one_that_waits_for_a_row_does_not_hold_up_the_others_for_long(pool: PgPool) {
            let serve = as_serve(&pool, 2);
            let writes = SureWrites::new("what the test writes");
            locked(&pool).await.commit().await.expect("the table");
            let mut holder = pool.begin().await.expect("a transaction");
            let row = sqlx::query("SELECT id FROM things FOR UPDATE").execute(&mut *holder);
            row.await.expect("its row");
            let waits = tokio::spawn({
                let (writes, serve) = (writes.clone(), serve.clone());
                async move {
                    let update = || sqlx::query("UPDATE things SET id = 1 WHERE id = 1");
                    writes.write(serve.writer(), update).await
                }
            });
            // By then it has given up once, and tries again.
            sleep(LOCK_WAIT + Duration::from_millis(500)).await;

            let began = Instant::now();
            let wrote = write(&writes, &serve, 2).await;

            let took = began.elapsed();
            assert_eq!(wrote.expect("no one holds the table"), 1);
            assert!(took < LOCK_WAIT + Duration::from_millis(500), "{took:?}");
            holder.rollback().await.expect("the row is free");
            assert_eq!(waits.await.expect("it ends").expect("it goes through"), 1);
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn one_that_a_lock_outlasts_gives_up_and_says_why(pool: PgPool) {
            let serve = as_serve(&pool, 2);
            let writes = SureWrites::new("what the test writes");
            let holder = locked(&pool).await;

            let began = Instant::now();
            let wrote = write(&writes, &serve, 2).await;

            let (took, error) = (began.elapsed(), wrote.expect_err("the table is locked"));
            let longest = SureWrites::LONGEST..SureWrites::LONGEST + LOCK_WAIT * 2;
            assert!(longest.contains(&took), "{took:?}");
            let why = error.source().expect("why");
            let what = "what the test writes cannot be changed";
            assert!(why.to_string().starts_with(what), "{why}");
            assert!(is_busy(why), "nothing is broken");
            assert_eq!(waiting(&pool).await, 0, "nor does Postgres go on");
            holder.rollback().await.expect("the lock goes");
            assert_eq!(written(&pool).await, 0);

            // Any other failure is no reason to go on.
            let none = sqlx::raw_sql("DROP TABLE things").execute(&pool);
            none.await.expect("no table");
            let began = Instant::now();
            assert!(write(&writes, &serve, 2).await.is_err());
            assert!(began.elapsed() < LOCK_WAIT);
        }
    }
}
