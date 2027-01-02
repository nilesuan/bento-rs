//! Who asks Postgres for a table while somebody locks it: one at a time.

use std::{
    sync::{Mutex, PoisonError},
    time::Duration,
};

use kernel::AppError;
use tokio::time::{Instant, sleep};

use super::{Connections, Held, LOCK_WAIT};
use crate::busy::OutOfTime;

/// What the statements on one table have found of a lock on it. Once one has
/// waited for it in vain, the way is shut, and one at a time tries. The first
/// that gets an answer, as soon as the lock is gone, opens it for all.
#[derive(Debug, Default)]
pub(super) struct Gate {
    /// While the way is shut: from when on the next may try.
    next_try: Mutex<Option<Instant>>,
}

/// What a statement that has a connection knew of the lock as it began.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Turn {
    /// Of none.
    Free,
    /// That one is held, or was: it is the one that tries, until then.
    Tries(Instant),
}

/// How a statement ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ended {
    Answered,
    /// It [waited for a lock](waited_for_a_lock) in vain.
    Locked,
    Failed,
}

/// What becomes of the way as a statement ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Way {
    /// This one is the first to find a lock.
    Shuts,
    Opens,
    Stays,
}

/// How often one that waits for what another finds looks whether it has.
pub(super) const LOOK_AGAIN: Duration = Duration::from_millis(50);

impl Gate {
    /// For how long one that tries may not have heard yet that the lock is
    /// gone: no table that is free takes longer to answer.
    const A_MOMENT: Duration = Duration::from_millis(500);

    /// One of `connections`, for a statement that may ask Postgres now. `None`
    /// while another tries.
    pub(super) async fn connection(
        &self,
        connections: Connections<'_>,
    ) -> Result<Option<(Held, Turn)>, sqlx::Error> {
        // Asked before it waits for a connection, and again once it has one:
        // those that wait for one while the first find the lock would
        // otherwise each wait for it too, one after the other.
        if self.tries_another() {
            return Ok(None);
        }
        let held = connections.acquire().await?;
        Ok(self.turn().map(|turn| (held, turn)))
    }

    fn tries_another(&self) -> bool {
        self.with(|next_try| next_try.is_some_and(|next| Instant::now() < next))
    }

    /// Whether a statement may ask Postgres now, and as what.
    fn turn(&self) -> Option<Turn> {
        self.with(|next_try| {
            let now = Instant::now();
            match *next_try {
                None => Some(Turn::Free),
                Some(next) if now < next => None,
                Some(_) => {
                    // Should nobody hear what comes of it, as when its client
                    // hangs up, Postgres has ended it by then.
                    let until = now + LOCK_WAIT;
                    *next_try = Some(until);
                    Some(Turn::Tries(until))
                }
            }
        })
    }

    /// Waits for what the one that tries hears, if it has only just begun: the
    /// lock may be gone, and the way about to open. Nobody waits for the one
    /// that tries after it.
    pub(super) async fn wait_a_moment(&self) {
        let first = self.with(|next_try| *next_try);
        let has_just_begun =
            || first.is_some_and(|until| Instant::now() + LOCK_WAIT < until + Self::A_MOMENT);
        while has_just_begun() && self.with(|next_try| *next_try == first) {
            sleep(LOOK_AGAIN).await;
        }
    }

    /// Learns how the statement whose `turn` it was has `ended`.
    pub(super) fn learn(&self, turn: Turn, ended: Ended) -> Way {
        self.with(|next_try| match (ended, turn, *next_try) {
            (Ended::Answered, _, Some(_)) => {
                *next_try = None;
                Way::Opens
            }
            (Ended::Locked, _, None) => {
                *next_try = Some(Instant::now());
                Way::Shuts
            }
            // The next may try at once, whatever this one ended with. Of those
            // that waited with the first, none lets another try beside it.
            (Ended::Locked | Ended::Failed, Turn::Tries(until), Some(next)) if next == until => {
                *next_try = Some(Instant::now());
                Way::Stays
            }
            _ => Way::Stays,
        })
    }

    fn with<T>(&self, work: impl FnOnce(&mut Option<Instant>) -> T) -> T {
        work(&mut self.next_try.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Ended {
    pub(super) fn of<T>(answer: &Result<T, sqlx::Error>) -> Self {
        match answer {
            Ok(_) => Self::Answered,
            Err(error) if waited_for_a_lock(error) => Self::Locked,
            Err(_) => Self::Failed,
        }
    }
}

/// Whether Postgres ended the statement since it waited for a lock for as long
/// as its session, or its transaction, may (`lock_not_available`). It has
/// changed nothing then.
pub fn waited_for_a_lock(error: &sqlx::Error) -> bool {
    let error = error.as_database_error();
    error.is_some_and(|error| error.code().as_deref() == Some("55P03"))
}

/// Why a [`CommonRead`](super::CommonRead) failed without asking Postgres, or a
/// write of [`SureWrites`](super::SureWrites) gave up: `what` cannot be `done`,
/// such as "read", while another transaction holds a lock that the last one
/// waited for in vain.
pub(super) fn is_locked(what: &str, done: &str) -> AppError {
    let why = "another transaction holds a lock on a table that it is in";
    AppError::internal(OutOfTime(format!("{what} cannot be {done}: {why}")))
}

/// What the tests of both that go through a gate need.
#[cfg(test)]
pub(super) mod a_locked_table {
    use std::num::NonZeroU32;

    use sqlx::{ConnectOptions as _, PgPool, PgTransaction};

    use crate::database::{self, Database};

    /// The test's database, with a pool of `size` connections as `serve`
    /// makes its own, each of which says so to Postgres.
    pub(crate) fn as_serve(pool: &PgPool, size: u32) -> Database {
        let mut url = pool.connect_options().to_url_lossy();
        url.query_pairs_mut()
            .append_pair("application_name", "serve");
        let size = NonZeroU32::new(size).expect("not 0");
        let serve = database::pool(url.as_str(), size, 0);
        serve.expect("a pool").into()
    }

    /// Makes the table `things`, with one row, and locks it until the
    /// transaction ends.
    pub(crate) async fn locked(pool: &PgPool) -> PgTransaction<'static> {
        let made = sqlx::raw_sql("CREATE TABLE things AS SELECT 1 AS id").execute(pool);
        made.await.expect("a table");
        lock(pool).await
    }

    pub(crate) async fn lock(pool: &PgPool) -> PgTransaction<'static> {
        let mut holder = pool.begin().await.expect("a transaction");
        let locked = sqlx::raw_sql("LOCK TABLE things").execute(&mut *holder);
        locked.await.expect("the lock");
        holder
    }

    /// How many sessions of [`as_serve`] wait for a lock just now.
    pub(crate) async fn waiting(pool: &PgPool) -> i64 {
        let waiting = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE datname = current_database() \
             AND application_name = 'serve' AND wait_event_type = 'Lock'",
        );
        waiting.fetch_one(pool).await.expect("Postgres answers")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gate of a table, the turn that somebody has who waited for the lock
    /// with the first, and that of the one that tries.
    fn shut() -> (Gate, Turn, Turn) {
        let gate = Gate::default();
        assert_eq!([gate.turn(), gate.turn()], [Some(Turn::Free); 2]);
        assert_eq!(gate.learn(Turn::Free, Ended::Locked), Way::Shuts);
        let tries = gate.turn().expect("one tries");
        assert!(matches!(tries, Turn::Tries(_)));
        assert!(gate.tries_another() && gate.turn().is_none());
        (gate, Turn::Free, tries)
    }

    #[tokio::test]
    async fn the_first_answer_opens_the_way_for_all() {
        let (gate, with_the_first, _) = shut();
        assert_eq!(gate.learn(with_the_first, Ended::Answered), Way::Opens);

        assert_eq!([gate.turn(), gate.turn()], [Some(Turn::Free); 2]);
        assert_eq!(gate.learn(Turn::Free, Ended::Answered), Way::Stays);
    }

    /// Whatever the one that tried ended with. Postgres may have started again,
    /// with no lock left: the next finds out at once.
    #[tokio::test]
    async fn the_next_tries_as_soon_as_one_has_failed() {
        for ended in [Ended::Locked, Ended::Failed] {
            let (gate, _, tries) = shut();
            assert_eq!(gate.learn(tries, ended), Way::Stays);

            assert!(!gate.tries_another());
            let next = gate.turn();
            assert!(matches!(next, Some(Turn::Tries(_))), "{ended:?}: {next:?}");
        }
    }

    #[tokio::test]
    async fn of_those_that_waited_with_the_first_none_lets_another_try_beside_the_one_that_does() {
        for ended in [Ended::Locked, Ended::Failed] {
            let (gate, with_the_first, _) = shut();
            assert_eq!(gate.learn(with_the_first, ended), Way::Stays);
            assert_eq!(gate.turn(), None, "{ended:?}");
        }
    }

    /// The answer to one took longer than its turn, and another tries by then.
    #[tokio::test(start_paused = true)]
    async fn one_that_ends_late_lets_nobody_try_beside_the_next() {
        for ended in [Ended::Locked, Ended::Failed] {
            let (gate, _, late) = shut();
            tokio::time::advance(LOCK_WAIT).await;
            assert!(matches!(gate.turn(), Some(Turn::Tries(_))));

            assert_eq!(gate.learn(late, ended), Way::Stays);
            assert_eq!(gate.turn(), None, "{ended:?}");
        }
    }

    #[tokio::test]
    async fn any_other_failure_says_nothing_of_a_lock() {
        let gate = Gate::default();
        let failed = Ended::of::<()>(&Err(sqlx::Error::PoolTimedOut));
        assert_eq!(gate.learn(Turn::Free, failed), Way::Stays);
        assert_eq!(gate.turn(), Some(Turn::Free));
    }

    /// One that came as another began to try waits for what that one hears,
    /// and for no longer than a free table takes to answer.
    #[tokio::test(start_paused = true)]
    async fn who_comes_as_one_begins_to_try_waits_a_moment_for_what_it_hears() {
        for ended in [Ended::Answered, Ended::Locked] {
            let (gate, _, tries) = shut();
            let began = Instant::now();
            let heard = async {
                sleep(Gate::A_MOMENT / 2).await;
                gate.learn(tries, ended);
                // The next begins at once.
                gate.turn()
            };
            tokio::join!(gate.wait_a_moment(), heard);
            assert!(began.elapsed() < Gate::A_MOMENT);
        }

        let (gate, _, _) = shut();
        let began = Instant::now();
        gate.wait_a_moment().await;
        assert_eq!(began.elapsed(), Gate::A_MOMENT, "nothing is heard");
        // By now, that one waits for the lock.
        gate.wait_a_moment().await;
        assert_eq!(began.elapsed(), Gate::A_MOMENT);
    }

    /// As when its client hangs up, and nobody hears what comes of it.
    #[tokio::test(start_paused = true)]
    async fn one_that_says_no_more_keeps_the_others_away_until_postgres_has_ended_it() {
        let (gate, _, _) = shut();
        tokio::time::advance(LOCK_WAIT * 9 / 10).await;
        assert!(gate.tries_another() && gate.turn().is_none());

        tokio::time::advance(LOCK_WAIT / 10).await;
        assert!(!gate.tries_another());
        assert!(matches!(gate.turn(), Some(Turn::Tries(_))));
    }
}
