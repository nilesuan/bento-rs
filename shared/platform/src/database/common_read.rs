//! A read that nearly every request makes, while somebody locks its tables.

use std::{fmt, sync::Arc};

use kernel::AppError;
use sqlx::{
    FromRow, Postgres,
    postgres::{PgArguments, PgRow},
    query::QueryAs,
};

use super::{
    Connections, Held,
    gate::{Ended, Gate, Turn, Way, is_locked},
};

/// A read that nearly every request makes, such as what its caller may do, so
/// that it takes one connection, and not all, while somebody locks a table
/// that it reads (ADR 0247).
///
/// Each statement that needs a locked table holds its connection for
/// [`LOCK_WAIT`](super::LOCK_WAIT). With a pool of 10, five such requests a
/// second hold them all, and the requests that need other tables wait behind
/// them. So once one has waited for nothing, the next fail without a
/// connection, but for one at a time, which tries: the first that gets an
/// answer, as soon as the lock is gone, opens the way for all. They fail at
/// once, or, where that one has only just begun, in a moment: it may be about
/// to hear that the lock is gone.
///
/// Only for one `SELECT`, the same but for its values, that locks no row: it
/// waits for nothing but the tables that it names, so what one finds goes for
/// the others.
///
/// Cloning is cheap: clones are one read.
#[derive(Clone)]
pub struct CommonRead(Arc<Shared>);

struct Shared {
    /// What it reads, as the log and the error name it.
    what: &'static str,
    gate: Gate,
}

impl CommonRead {
    /// `what` it reads is the subject of a sentence, such as "what callers
    /// may do".
    pub fn new(what: &'static str) -> Self {
        let gate = Gate::default();
        Self(Arc::new(Shared { what, gate }))
    }

    /// Every row that `query` finds, as `query.fetch_all(connections)` does.
    pub async fn fetch_all<O>(
        &self,
        connections: Connections<'_>,
        query: QueryAs<'_, Postgres, O, PgArguments>,
    ) -> Result<Vec<O>, AppError>
    where
        O: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        let (mut held, turn) = self.connection(connections).await?;
        let rows = query.fetch_all(&mut *held).await;
        self.answered(turn, held, rows).await
    }

    /// The one row that `query` finds, as `query.fetch_one(connections)` does.
    pub async fn fetch_one<O>(
        &self,
        connections: Connections<'_>,
        query: QueryAs<'_, Postgres, O, PgArguments>,
    ) -> Result<O, AppError>
    where
        O: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        let (mut held, turn) = self.connection(connections).await?;
        let row = query.fetch_one(&mut *held).await;
        self.answered(turn, held, row).await
    }

    /// One of `connections` to read with, unless a lock is held that another
    /// read tries just now.
    async fn connection(&self, connections: Connections<'_>) -> Result<(Held, Turn), AppError> {
        let gate = &self.0.gate;
        let mut turn = gate.connection(connections).await;
        if matches!(turn, Ok(None)) {
            gate.wait_a_moment().await;
            turn = gate.connection(connections).await;
        }
        turn.map_err(AppError::internal)?
            .ok_or_else(|| is_locked(self.0.what, "read"))
    }

    /// Learns from what Postgres answered to the read whose turn this was, and
    /// gives its connection back.
    async fn answered<T>(
        &self,
        turn: Turn,
        held: Held,
        answer: Result<T, sqlx::Error>,
    ) -> Result<T, AppError> {
        match self.0.gate.learn(turn, Ended::of(&answer)) {
            Way::Shuts => tracing::warn!(
                "{} cannot be read: another transaction holds a lock on a table that it is in. \
                 Until it lets go, each request that needs it fails, and one at a time tries \
                 again. {} says how to find who holds it",
                self.0.what,
                kernel::document!("docs/product/runbook.md#rb-07-a-dependency-is-down")
            ),
            Way::Opens => {
                tracing::info!("{} can be read again: no lock is in the way", self.0.what);
            }
            Way::Stays => {}
        }
        let answer = answer.map_err(AppError::internal)?;
        held.done().await.map_err(AppError::internal)?;
        Ok(answer)
    }
}

/// What it reads, and nothing of what was read.
impl fmt::Debug for CommonRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("CommonRead").field(&self.0.what).finish()
    }
}

#[cfg(test)]
mod tests {
    // The tests are in a module named after the integration whose service
    // they need, which CI selects them by (xtask/src/integrations.rs).
    mod postgres {
        use std::{error::Error as _, time::Duration};

        use sqlx::PgPool;
        use tokio::time::Instant;
        use tracing::instrument::WithSubscriber as _;
        use tracing_subscriber::layer::SubscriberExt as _;

        use super::super::*;
        use crate::{
            busy::OutOfTime,
            database::{
                Database, LOCK_WAIT,
                gate::a_locked_table::{as_serve, locked, waiting},
                tests::Logged,
            },
        };

        async fn read(reads: &CommonRead, serve: &Database) -> Result<Vec<(i32,)>, AppError> {
            reads
                .fetch_all(serve.reader(), sqlx::query_as("SELECT id FROM things"))
                .await
        }

        /// Whether it failed without asking Postgres.
        fn is_locked<T>(answer: &Result<T, AppError>) -> bool {
            let source = answer.as_ref().err().and_then(|error| error.source());
            source.is_some_and(|source| source.is::<OutOfTime>())
        }

        /// Whoever needs another table then finds a connection.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn while_its_table_is_locked_one_at_a_time_waits_and_the_others_fail_at_once(
            pool: PgPool,
        ) {
            let serve = as_serve(&pool, 3);
            let reads = CommonRead::new("what the test reads");
            let holder = locked(&pool).await;

            // Three of them find the lock. The others wait for a connection
            // meanwhile, and not for the lock then.
            let began = Instant::now();
            let mut first = tokio::task::JoinSet::new();
            for _ in 0..30 {
                let (reads, serve) = (reads.clone(), serve.clone());
                first.spawn(async move { is_locked(&read(&reads, &serve).await) });
            }
            let at_once = first.join_all().await.into_iter().filter(|locked| *locked);
            let (at_once, took) = (at_once.count(), began.elapsed());
            // One of those may have been let through to try.
            assert!((26..=27).contains(&at_once), "{at_once} of 30");
            assert!(took < LOCK_WAIT * 3, "{took:?}");

            let another = || {
                let (reads, serve) = (reads.clone(), serve.clone());
                tokio::spawn(async move { read(&reads, &serve).await.map(drop) });
            };
            let mut waited = Vec::new();
            let until = Instant::now() + LOCK_WAIT * 2;
            while Instant::now() < until {
                another();
                let began = Instant::now();
                let other = sqlx::query("SELECT 1").execute(serve.reader()).await;
                other.expect("another table's request is answered");
                assert!(began.elapsed() < Duration::from_millis(500));
                waited.push(waiting(&pool).await);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(waited.iter().max(), Some(&1), "{waited:?}");

            // The one that waits as the lock goes is the first to know.
            while waiting(&pool).await == 0 {
                another();
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            holder.rollback().await.expect("the lock goes");
            let free = Instant::now();
            while read(&reads, &serve).await.is_err() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let after = free.elapsed();
            assert!(after < Duration::from_millis(500), "{after:?}");
        }

        /// Nobody fails who comes with the first that finds the lock gone.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn once_the_lock_is_gone_all_that_come_at_once_are_answered(pool: PgPool) {
            let serve = as_serve(&pool, 3);
            let reads = CommonRead::new("what the test reads");
            let holder = locked(&pool).await;
            assert!(read(&reads, &serve).await.is_err(), "it waits, and finds");
            holder.rollback().await.expect("the lock goes");
            // Each connection is open, so that three ask at the same moment.
            let open = (0..3).map(|_| serve.reader().acquire());
            drop(futures_util::future::join_all(open).await);

            let all = (0..30).map(|_| read(&reads, &serve));
            for answer in futures_util::future::join_all(all).await {
                assert_eq!(answer.expect("an answer"), [(1,)]);
            }
        }

        /// Postgres goes on with what a client that hung up had asked for.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn one_whose_caller_leaves_lets_no_other_try_while_it_waits(pool: PgPool) {
            let serve = as_serve(&pool, 3);
            let reads = CommonRead::new("what the test reads");
            let _holder = locked(&pool).await;
            assert!(read(&reads, &serve).await.is_err(), "it waits, and finds");

            let mut most = 0;
            let until = Instant::now() + LOCK_WAIT + LOCK_WAIT / 2;
            while Instant::now() < until {
                let leaves = read(&reads, &serve);
                let left = tokio::time::timeout(Duration::from_millis(50), leaves).await;
                assert!(left.is_err() || is_locked(&left.expect("an answer")));
                most = waiting(&pool).await.max(most);
            }

            assert_eq!(most, 1, "sessions that wait at once");
        }

        /// The one that tries may hold the last, and those that wait for it
        /// would be held up for as long.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn the_others_fail_without_a_connection(pool: PgPool) {
            let serve = as_serve(&pool, 1);
            let reads = CommonRead::new("what the test reads");
            let _holder = locked(&pool).await;
            assert!(read(&reads, &serve).await.is_err(), "it waits, and finds");
            let tries = tokio::spawn({
                let (reads, serve) = (reads.clone(), serve.clone());
                async move { is_locked(&read(&reads, &serve).await) }
            });
            while waiting(&pool).await == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }

            let other = read(&reads, &serve);
            let other = tokio::time::timeout(LOCK_WAIT / 2, other).await;

            assert!(is_locked(&other.expect("it waits for none")));
            assert!(!tries.await.expect("it ends"), "it asked Postgres");
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn the_log_says_as_it_starts_and_as_it_ends(pool: PgPool) {
            let serve = as_serve(&pool, 3);
            let reads = CommonRead::new("what the test reads");
            let logged = Logged::of("platform::database::common_read");
            // While there is one subscriber, tracing takes the thread that logs
            // a thing first to speak for all, and that of another test has
            // none.
            let _another = tracing::Dispatch::new(tracing_subscriber::registry());
            let subscriber = tracing_subscriber::registry().with(logged.clone());
            async {
                let holder = locked(&pool).await;
                let (one, other, third) = tokio::join!(
                    read(&reads, &serve),
                    read(&reads, &serve),
                    read(&reads, &serve)
                );
                assert!(one.is_err() && other.is_err() && third.is_err());
                let lines = logged.take();
                assert!(
                    matches!(&lines[..], [line] if line.starts_with("WARN")
                        && line.contains("what the test reads cannot be read")),
                    "{lines:#?}"
                );

                assert!(read(&reads, &serve).await.is_err(), "it tries again");
                assert_eq!(logged.take(), [""; 0], "no more of the same");

                holder.rollback().await.expect("the lock goes");
                assert_eq!(read(&reads, &serve).await.expect("an answer"), [(1,)]);
                let lines = logged.take();
                assert!(
                    matches!(&lines[..], [line] if line.starts_with("INFO")
                        && line.contains("what the test reads can be read again")),
                    "{lines:#?}"
                );
                assert!(read(&reads, &serve).await.is_ok());
                assert_eq!(logged.take(), [""; 0]);
            }
            .with_subscriber(subscriber)
            .await;
        }

        /// Any other failure says nothing of a lock: each asks Postgres.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn another_error_keeps_nobody_from_asking(pool: PgPool) {
            let serve = as_serve(&pool, 2);
            let reads = CommonRead::new("what the test reads");

            let first = read(&reads, &serve).await;
            let (one, other) = tokio::join!(read(&reads, &serve), read(&reads, &serve));
            for answer in [first, one, other] {
                let asked = answer.is_err() && !is_locked(&answer);
                assert!(asked, "no such table: {answer:?}");
            }
            let made = sqlx::raw_sql("CREATE TABLE things AS SELECT 1 AS id").execute(&pool);
            made.await.expect("a table");

            let one = reads
                .fetch_one::<(i32,)>(serve.reader(), sqlx::query_as("SELECT id FROM things"))
                .await;
            assert_eq!(one.expect("an answer"), (1,));
        }
    }
}
