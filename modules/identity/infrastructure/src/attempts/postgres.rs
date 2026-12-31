//! The counts of attempts in Postgres, for a module without a cache server
//! (ADR 0232).

use std::num::NonZeroU32;

use async_trait::async_trait;
use identity_domain::{Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter, Limit};
use kernel::{AppError, TimeDelta};
use platform::database::Database;
use uuid::Uuid;

use super::{AttemptThen, CHECK_WINDOW, Then, millis};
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
/// Postgres empties it once it has crashed, and on a replica that takes over,
/// which only lets each key try again sooner.
///
/// Every attempt past a limit would cost a transaction too, and wait for the
/// others of its key with a connection of the pool that every request shares:
/// ask it through a [`RememberingAttemptLimiter`](super::RememberingAttemptLimiter).
#[derive(Debug, Clone)]
pub struct PgAttemptLimiter {
    database: Database,
}

impl PgAttemptLimiter {
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
        }
    }

    /// Counts an attempt against a key of its own, which no caller's attempts
    /// are counted by, in a window of a second. `serve` and `work` call it as
    /// they start, where a limit on attempts is on, so that a role that may
    /// not read the table, or write to it, stops them there, rather than
    /// fails each sign-in, sign-up, and request for a link or a token.
    pub async fn check(&self) -> Result<(), AppError> {
        let key = AttemptKeys::random().principal(AttemptFlow::SignIn, Uuid::now_v7());
        let limit = Limit {
            max: NonZeroU32::MIN,
            window: CHECK_WINDOW,
        };
        self.attempt(AttemptFlow::SignIn, &[AttemptLimit { key, limit }])
            .await?;
        Ok(())
    }
}

/// Counts an attempt against each of `limits`, unless one of their keys has
/// had its most, and returns those that have, with how long each stays so.
async fn count(
    database: &Database,
    limits: &[AttemptLimit],
) -> Result<Vec<(AttemptLimit, TimeDelta)>, AppError> {
    let ids: Vec<Uuid> = limits.iter().map(|_| Uuid::now_v7()).collect();
    let keys: Vec<Vec<u8>> = limits
        .iter()
        .map(|limit| limit.key.as_bytes().to_vec())
        .collect();
    let windows: Vec<i64> = limits.iter().map(lasts).collect();
    let mut tx = begin(database).await?;
    let counted: Vec<(Vec<u8>, i64, i64)> = sqlx::query_as(COUNT)
        .bind(ids)
        .bind(keys)
        .bind(windows)
        .fetch_all(&mut *tx)
        .await
        .map_err(AppError::internal)?;
    let mut full = Vec::new();
    for limit in limits {
        let counted = counted
            .iter()
            .find(|(key, ..)| key.as_slice() == limit.key.as_bytes());
        let &(_, attempts, left) =
            counted.ok_or_else(|| AppError::internal("an attempt was not counted by its key"))?;
        if attempts > i64::from(limit.limit.max.get()) {
            // Another attempt may have opened the window while this one
            // waited for it, and so a little later than this one began.
            let left = left.clamp(1, lasts(limit));
            full.push((*limit, TimeDelta::milliseconds(left)));
        }
    }
    let ended = if full.is_empty() {
        tx.commit().await
    } else {
        tx.rollback().await
    };
    ended.map_err(AppError::internal)?;
    Ok(full)
}

/// How long the window of `limit` lasts, in milliseconds.
fn lasts(limit: &AttemptLimit) -> i64 {
    i64::try_from(millis(limit.limit.window)).unwrap_or(i64::MAX)
}

#[async_trait]
impl AttemptLimiter for PgAttemptLimiter {
    async fn attempt(
        &self,
        flow: AttemptFlow,
        limits: &[AttemptLimit],
    ) -> Result<Attempt, AppError> {
        self.attempt_then(flow, limits, Box::new(|_| ())).await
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

#[async_trait]
impl AttemptThen for PgAttemptLimiter {
    async fn attempt_then(
        &self,
        _flow: AttemptFlow,
        limits: &[AttemptLimit],
        then: Then,
    ) -> Result<Attempt, AppError> {
        if limits.is_empty() {
            then(&[]);
            return Ok(Attempt::Allowed);
        }
        let database = self.database.clone();
        let limits = limits.to_vec();
        to_its_end(async move {
            let full = count(&database, &limits).await?;
            then(&full);
            let longest = full.iter().map(|(_, left)| *left).max();
            Ok(
                longest.map_or(Attempt::Allowed, |retry_after| Attempt::Refused {
                    retry_after,
                }),
            )
        })
        .await
    }
}
