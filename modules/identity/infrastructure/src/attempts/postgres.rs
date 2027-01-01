//! The counts of attempts in Postgres, for a module without a cache server
//! (ADR 0232).

use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use identity_domain::{Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter, Limit};
use kernel::AppError;
use platform::database::Database;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{CHECK_WINDOW, Window, Windows, lock, millis, refused_for};
use crate::brief_writes::{begin, to_its_end};

/// Counts an attempt against each key of `$2`, with a row's id from `$1` and
/// its window from `$3`, in milliseconds, and returns what each then counts,
/// and how long its window lasts. In one order, so that two attempts that
/// share keys do not each wait for the other.
const COUNT: &str = "INSERT INTO identity.attempt_counts AS kept \
         (id, key, attempts, window_ends_at) \
     SELECT id, key, 1, now() + lasts * interval '1 millisecond' \
     FROM unnest($1::uuid[], $2::bytea[], $3::bigint[]) AS attempt (id, key, lasts) \
     ORDER BY key \
     ON CONFLICT (key) DO UPDATE SET \
         attempts = CASE WHEN kept.window_ends_at > now() \
             THEN kept.attempts + 1 ELSE 1 END, \
         window_ends_at = CASE WHEN kept.window_ends_at > now() \
             THEN kept.window_ends_at ELSE excluded.window_ends_at END \
     RETURNING key, attempts, \
         ceil(extract(epoch FROM window_ends_at - now()) * 1000)::bigint";

/// Passes over the rows that another instance's sweep holds, or an attempt.
const DELETE_ENDED: &str = "DELETE FROM identity.attempt_counts WHERE id IN ( \
         SELECT id FROM identity.attempt_counts WHERE window_ends_at < now() \
         ORDER BY window_ends_at LIMIT $1 FOR UPDATE SKIP LOCKED \
     )";

/// [`AttemptLimiter`] in the module's own database, on its writer, which
/// every instance of the server shares: a row per count, by the keyed hash
/// of what it counts, with the end of its window. The table holds no email
/// and no address.
///
/// It counts an attempt against every key at once, in one transaction, and
/// takes that back where a key had its most already: a refused attempt counts
/// against none. The rows stay locked meanwhile, so attempts made together on
/// any instance are never allowed past a limit. When Postgres does not
/// answer, the attempt fails, never allowed (ADR 0038).
///
/// The table is unlogged: a count waits for no disk, and for no replica.
/// Postgres empties it once it has crashed, and on a replica that takes over.
///
/// Each process counts the attempts that it allows in its memory too, and
/// refuses one that is past the limit there. So where counts are gone from the
/// table, or whoever can change the database takes them out as fast as they
/// come, a key still gets no more than the limit from each instance. The same
/// memory holds the keys that the table refused: until its window ends, each
/// is refused there, and costs the database nothing. In the table, every
/// attempt at one key waits for the one before, with a connection of the pool
/// that every request shares.
#[derive(Debug, Clone)]
pub struct PgAttemptLimiter {
    database: Database,
    /// What this process counts. A key that the table refused has had its
    /// most here too.
    here: Arc<Mutex<Windows>>,
}

/// What the table counts for a key, this attempt included, and how long its
/// window lasts.
struct Counted {
    attempts: i64,
    left: Duration,
}

impl PgAttemptLimiter {
    /// Holds `most` counts in memory at most, of 65 to 130 bytes each. When
    /// it holds that many, and more than half of their windows are still
    /// open, it forgets them all, and goes by the table alone for each.
    pub fn new(database: impl Into<Database>, most: usize) -> Self {
        Self {
            database: database.into(),
            here: Arc::new(Mutex::new(Windows {
                most: Some(most),
                ..Windows::default()
            })),
        }
    }

    /// Counts an attempt against a key of its own, which no caller's attempts
    /// are counted by, in a window of a second, and sweeps nothing. `serve` and
    /// `work` call it as they start, where a limit on attempts is on, so that
    /// a role that may not read the table, or write to it, stops them there,
    /// rather than fails each sign-in, sign-up, and request for a link or a
    /// token, or every sweep.
    pub async fn check(&self) -> Result<(), AppError> {
        let key = AttemptKeys::random().principal(AttemptFlow::SignIn, Uuid::now_v7());
        let limit = Limit {
            max: NonZeroU32::MIN,
            window: CHECK_WINDOW,
        };
        self.attempt(AttemptFlow::SignIn, &[AttemptLimit { key, limit }])
            .await?;
        self.delete_ended(0).await?;
        Ok(())
    }
}

/// How long an attempt has to wait, where `here` says that a key has had its
/// most.
fn full(here: &Mutex<Windows>, limits: &[AttemptLimit]) -> Option<Duration> {
    let (here, now) = (lock(here), Instant::now());
    let left = limits.iter().filter_map(|limit| here.left(limit, now));
    left.max()
}

/// Counts an attempt against the key of each of `limits`, in their order.
async fn count(
    connection: &mut PgConnection,
    limits: &[AttemptLimit],
) -> Result<Vec<Counted>, AppError> {
    let ids: Vec<Uuid> = limits.iter().map(|_| Uuid::now_v7()).collect();
    let keys: Vec<Vec<u8>> = limits
        .iter()
        .map(|limit| limit.key.as_bytes().to_vec())
        .collect();
    let windows: Vec<i64> = limits
        .iter()
        .map(|limit| i64::try_from(millis(limit.limit.window)).unwrap_or(i64::MAX))
        .collect();
    let rows: Vec<(Vec<u8>, i64, i64)> = sqlx::query_as(COUNT)
        .bind(ids)
        .bind(keys)
        .bind(windows)
        .fetch_all(connection)
        .await
        .map_err(AppError::internal)?;
    let counted = |limit: &AttemptLimit| {
        let key = limit.key.as_bytes();
        let row = rows.iter().find(|(counted, ..)| counted.as_slice() == key);
        let &(_, attempts, left) =
            row.ok_or_else(|| AppError::internal("an attempt was not counted by its key"))?;
        // Another attempt may have opened the window while this one waited for
        // the row, and so later than this one's transaction began.
        let left = u64::try_from(left).unwrap_or(0);
        Ok(Counted {
            attempts,
            left: Duration::from_millis(left.clamp(1, millis(limit.limit.window))),
        })
    };
    limits.iter().map(counted).collect()
}

/// Counts the attempt in `here` as well, unless the table, or `here`, says
/// that a key had its most before: how long it has to wait then. `asked` is
/// when the table was asked, so that no window ends later here than there.
fn count_here(
    here: &mut Windows,
    asked: Instant,
    limits: &[AttemptLimit],
    counted: &[Counted],
) -> Option<Duration> {
    let now = Instant::now();
    // Those that it drops for want of room go by the table alone.
    let _ = here.prune(now);
    let mut wait = None;
    for (limit, there) in limits.iter().zip(counted) {
        let most = limit.limit.max.get();
        if there.attempts > i64::from(most) {
            let full = Window {
                count: most,
                ends: asked + there.left,
            };
            here.open.insert(limit.key, full);
            wait = wait.max(Some(there.left));
        }
        wait = wait.max(here.left(limit, now));
    }
    if wait.is_some() {
        return wait;
    }
    for (limit, there) in limits.iter().zip(counted) {
        let opened = Window {
            count: 0,
            ends: asked + there.left,
        };
        let window = here.get(&limit.key, now).unwrap_or(opened);
        let count = window.count.saturating_add(1);
        here.open.insert(limit.key, Window { count, ..window });
    }
    None
}

#[async_trait]
impl AttemptLimiter for PgAttemptLimiter {
    async fn attempt(
        &self,
        _flow: AttemptFlow,
        limits: &[AttemptLimit],
    ) -> Result<Attempt, AppError> {
        if limits.is_empty() {
            return Ok(Attempt::Allowed);
        }
        if let Some(left) = full(&self.here, limits) {
            return Ok(refused_for(left));
        }
        let asked = Instant::now();
        let (database, here) = (self.database.clone(), Arc::clone(&self.here));
        let limits = limits.to_vec();
        to_its_end(async move {
            let mut tx = begin(&database).await?;
            // Of many that come at once, others may have had a key's most
            // while this one waited for its connection: it need not wait for
            // the key's row as well.
            let wait = match full(&here, &limits) {
                None => {
                    let counted = count(&mut tx, &limits).await?;
                    count_here(&mut lock(&here), asked, &limits, &counted)
                }
                left => left,
            };
            if let Some(wait) = wait {
                tx.rollback().await.map_err(AppError::internal)?;
                return Ok(refused_for(wait));
            }
            tx.commit().await.map_err(AppError::internal)?;
            Ok(Attempt::Allowed)
        })
        .await
    }

    async fn delete_ended(&self, limit: u32) -> Result<u64, AppError> {
        let deleted = sqlx::query(DELETE_ENDED)
            .bind(i64::from(limit))
            .execute(self.database.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}
