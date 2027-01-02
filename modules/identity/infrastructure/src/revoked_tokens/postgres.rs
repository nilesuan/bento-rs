//! The list of revoked access tokens in Postgres, for a module without a
//! cache server (ADR 0231).

use std::sync::{Arc, atomic::AtomicI64};

use async_trait::async_trait;
use identity_domain::{RevokedTokens, SessionId};
use kernel::{AppError, TimeDelta, Timestamp};
use platform::database::{CommonRead, Database};
use uuid::Uuid;

use super::{millis, refuses_for_its_age, until_a_token_holds};
use crate::brief_writes::{to_its_end, write};

/// The id of the row that says when the list began, which no session, client
/// secret, user or service account has.
const START: Uuid = Uuid::nil();

/// Reads the rows `$1`, the start among them, in one round trip: whether one
/// of the others is there, the second that the list began, where the start
/// counts, and whether that ends soon.
const READ: &str = "SELECT \
         COALESCE(bool_or(began IS NULL), false), \
         max(began) FILTER (WHERE server_started_at = pg_postmaster_start_time() \
             AND written_in = (SELECT oid::bigint FROM pg_database \
                 WHERE datname = current_database()) \
             AND xmin = written_by), \
         COALESCE(bool_or(began IS NOT NULL \
             AND expires_at < now() + interval '12 hours'), false) \
     FROM identity.revoked_tokens \
     WHERE id = ANY($1) AND expires_at > now()";

/// Has the list begin in the second `$2`, or in the one that the start says
/// already, if that is later, so that an instance whose clock is behind lets
/// in no token that the list refused. Leaves a start that counts as it is:
/// one of the instances that find at once that the list must begin begins
/// it.
const BEGIN: &str = "INSERT INTO identity.revoked_tokens AS kept \
         (id, expires_at, began, server_started_at, written_in, written_by) \
     SELECT $1, now() + interval '1 day', $2, pg_postmaster_start_time(), oid::bigint, \
         pg_current_xact_id()::xid \
     FROM pg_database WHERE datname = current_database() \
     ON CONFLICT (id) DO UPDATE SET \
         began = GREATEST(kept.began, excluded.began), \
         expires_at = excluded.expires_at, \
         server_started_at = excluded.server_started_at, \
         written_in = excluded.written_in, \
         written_by = excluded.written_by \
     WHERE NOT (kept.expires_at > now() \
         AND kept.server_started_at = excluded.server_started_at \
         AND kept.written_in = excluded.written_in \
         AND kept.xmin = kept.written_by)";

/// Has a start that counts do so for another day. One that does not, by now,
/// stays one that does not: it leaves the server and the database as the row
/// has them.
const GO_ON: &str = "UPDATE identity.revoked_tokens \
     SET expires_at = now() + interval '1 day', written_by = pg_current_xact_id()::xid \
     WHERE id = $1 AND expires_at > now() AND xmin = written_by";

/// Lists `$1` for `$2` milliseconds, unless one is listed for longer
/// already. In one order, so that two that list the same ones at once do
/// not each wait for the other.
const LIST: &str = "INSERT INTO identity.revoked_tokens AS kept (id, expires_at) \
     SELECT DISTINCT id, now() + $2 * interval '1 millisecond' \
     FROM unnest($1::uuid[]) AS listed (id) ORDER BY id \
     ON CONFLICT (id) DO UPDATE SET expires_at = excluded.expires_at \
     WHERE kept.expires_at < excluded.expires_at";

/// Passes over the rows that another instance's sweep holds.
const DELETE_EXPIRED: &str = "DELETE FROM identity.revoked_tokens WHERE id IN ( \
         SELECT id FROM identity.revoked_tokens WHERE expires_at < now() \
         ORDER BY expires_at LIMIT $1 FOR UPDATE SKIP LOCKED \
     )";

/// [`RevokedTokens`] in the module's own database, on its writer, which
/// every instance of the server shares: a row per entry, by the id of the
/// session, client secret, user or service account whose tokens it refuses,
/// with the time until when.
///
/// The table is unlogged (`UNLOGGED`): a sign-out waits for no disk, and for
/// no replica. Postgres empties such a table where it may have lost the last
/// of its rows: once it has crashed, and on a replica that takes over. So
/// the list is complete only since it began, and one more row, of
/// [`START`], says when that was. It counts
///
/// - while it is there: it goes with the entries, whatever empties the
///   table, a hand included;
/// - on the Postgres server that wrote it, until that restarts: the files
///   that one starts on may be a backup's;
/// - in the database that it was written in: a copy of that one on the same
///   server, made with `CREATE DATABASE … TEMPLATE`, has the row as it was;
/// - where the transaction that wrote it is the one that it names: a dump
///   that is restored to the same server writes it in another;
/// - for a day from when the list was last asked to
///   [`begin`](RevokedTokens::begin), as each flow that issues a token does:
///   longer than any token lives. So one that was left for a cache server
///   does not count when the module comes back to it.
///
/// Where it does not, entries may be missing, and the list begins again:
/// every token issued before is refused once, rather than a revoked one let
/// back in, as with a list in Redis whose server restarted (ADR 0099).
/// Postgres's own signs leave out two: a machine that is put back to a
/// snapshot of its memory, and a server that was cut off and replaced, and
/// takes over again as it was. There an operator empties the table (runbook,
/// RB-07).
///
/// One statement reads the start and the entries of a token, so both are as
/// they were at one moment, and it is the only one that a signed-in request
/// needs. While Postgres does not answer, it fails, and so does the request,
/// rather than let a revoked token in.
#[derive(Debug, Clone)]
pub struct PgRevokedTokens {
    database: Database,
    /// What each signed-in request asks of the list.
    reads: CommonRead,
    /// See [`until_a_token_holds`].
    logged_ahead: Arc<AtomicI64>,
}

/// What one round trip reads of the list.
struct Reading {
    /// Whether one of the entries asked for is on the list.
    listed: bool,
    /// The second the list began, where its start counts: where it does not,
    /// entries may be missing.
    began: Option<i64>,
    /// Whether the start counts for less than half a day more.
    ends_soon: bool,
}

impl PgRevokedTokens {
    pub fn new(database: impl Into<Database>) -> Self {
        Self {
            database: database.into(),
            reads: CommonRead::new("the list of revoked access tokens"),
            logged_ahead: Arc::default(),
        }
    }

    /// Reads the list as for a token, has it begin where it has not, lists a
    /// fresh id, which no token carries, for a second, and sweeps nothing.
    /// `serve` and `work` call it as they start, so that a role that may not
    /// read the table, or write to it, stops them there, rather than fails
    /// every signed-in request, every sign-out or every sweep.
    pub async fn check(&self) -> Result<(), AppError> {
        self.begun(&[]).await?;
        self.list(vec![Uuid::now_v7()], TimeDelta::seconds(1))
            .await?;
        self.delete_expired(0).await?;
        Ok(())
    }

    async fn reading(&self, entries: &[Uuid]) -> Result<Reading, AppError> {
        let query = sqlx::query_as(READ).bind([&[START], entries].concat());
        let (listed, began, ends_soon) =
            self.reads.fetch_one(self.database.writer(), query).await?;
        Ok(Reading {
            listed,
            began,
            ends_soon,
        })
    }

    /// Whether one of `entries` is listed, and the second the list began in:
    /// here and now, where it has not. Once it has, the list is read again,
    /// and only that counts: another instance may have begun it in between,
    /// and listed one of them since.
    async fn begun(&self, entries: &[Uuid]) -> Result<(bool, i64), AppError> {
        let list = self.reading(entries).await?;
        if let Some(began) = list.began {
            return Ok((list.listed, began));
        }
        self.begin_again().await?;
        let list = self.reading(entries).await?;
        let began = list.began.ok_or_else(|| {
            AppError::internal("the list of revoked tokens was emptied again as it began")
        })?;
        Ok((list.listed, began))
    }

    /// Has the list begin, unless another instance just did. Once it has, no
    /// other check says so in the log, so this does, even when the caller has
    /// left.
    async fn begin_again(&self) -> Result<(), AppError> {
        let database = self.database.clone();
        let now = Timestamp::now().timestamp();
        to_its_end(async move {
            let begin = sqlx::query(BEGIN).bind(START).bind(now);
            if write(&database, begin).await? > 0 {
                warn_that_it_begins();
            }
            Ok(())
        })
        .await
    }

    async fn go_on(&self) -> Result<(), AppError> {
        write(&self.database, sqlx::query(GO_ON).bind(START)).await?;
        Ok(())
    }

    async fn list(&self, entries: Vec<Uuid>, ttl: TimeDelta) -> Result<(), AppError> {
        let database = self.database.clone();
        let millis = i64::try_from(millis(ttl)).unwrap_or(i64::MAX);
        to_its_end(async move {
            let list = sqlx::query(LIST).bind(entries).bind(millis);
            write(&database, list).await?;
            Ok(())
        })
        .await
    }
}

fn warn_that_it_begins() {
    tracing::warn!(
        "the list of revoked access tokens begins again: it is new, its Postgres restarted or \
         was replaced, or nobody was given a token for a day; every access token issued before \
         is refused, and its client must refresh"
    );
}

#[async_trait]
impl RevokedTokens for PgRevokedTokens {
    async fn begin(&self) -> Result<(), AppError> {
        let list = self.reading(&[]).await?;
        let began = match list.began {
            Some(began) if list.ends_soon => {
                self.go_on().await?;
                began
            }
            Some(began) => began,
            None => self.begun(&[]).await?.1,
        };
        until_a_token_holds(began, &self.logged_ahead).await
    }

    async fn revoke_sessions(
        &self,
        sessions: &[SessionId],
        ttl: TimeDelta,
    ) -> Result<(), AppError> {
        if sessions.is_empty() {
            return Ok(());
        }
        let sessions = sessions.iter().map(|session| session.as_uuid()).collect();
        self.list(sessions, ttl).await
    }

    async fn revoke_principal(&self, principal: Uuid, ttl: TimeDelta) -> Result<(), AppError> {
        self.list(vec![principal], ttl).await
    }

    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        let session = session.map(SessionId::as_uuid);
        let entries: Vec<Uuid> = [Some(principal), session].into_iter().flatten().collect();
        let (listed, began) = self.begun(&entries).await?;
        Ok(listed || refuses_for_its_age(issued_at, began).await)
    }

    async fn delete_expired(&self, limit: u32) -> Result<u64, AppError> {
        let deleted = sqlx::query(DELETE_EXPIRED)
            .bind(i64::from(limit))
            .execute(self.database.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}
