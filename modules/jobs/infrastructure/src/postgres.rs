use std::{error::Error as _, sync::Arc, time::Duration};

use async_trait::async_trait;
use jobs_domain::{
    Backlog, ChangeLog, ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, JobsError, Lease,
    QueuedJob, UniqueKey, UniqueKeys,
};
use kernel::{
    AppError, Change, ChangeFilter, CursorKey as _, Direction, Page, PageRequest, TenantId,
    TimeAndId, TimeDelta, Timestamp,
};
use platform::{
    config::EncryptionMode,
    crypto::{KeysError, ModuleKeys, Opener},
    database::{
        Connections, Database, PgTimestamp, list_changes, push_equals, push_page, record_change,
    },
};
use sqlx::{
    FromRow, Postgres, QueryBuilder,
    postgres::{PgArguments, PgRow},
    query::QueryAs,
};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    keys::{Closed, DEAD_ERROR, DEAD_PAYLOAD, LAST_ERROR, PAYLOAD, as_kept, ties, with_code},
    patience::{LeftToOthers, Patience},
    wait::Wait,
};

/// [`JobQueue`] backed by the `jobs.jobs` table. Workers on any number of
/// servers claim from it side by side: `FOR UPDATE SKIP LOCKED` gives each
/// claim jobs that no other claim is taking.
///
/// What a job carries, and why it last failed, is encrypted for its row and
/// its kind (ADR 0184), so nobody without the module's key makes one job into
/// another. A job that does not open is no job until it does: a claim sets it
/// aside for a minute or an hour, and names it in the log. Where no instance
/// opens it, the claim takes others in its place for a second. They come in
/// the order in which they fell due, so it comes back after those that waited
/// meanwhile.
#[derive(Debug, Clone)]
pub struct PgJobQueue {
    db: Database,
    keys: ModuleKeys,
    others: LeftToOthers,
}

macro_rules! job_columns {
    () => {
        "id, kind, payload, run_at, attempts, enqueued_at, last_error, trace, passed_over_at, \
         unique_key, encrypted_payload, encrypted_last_error, key_version, unique_code, tenant_id"
    };
}

impl PgJobQueue {
    /// The queue in `db`, whose jobs `keys` encrypt: the module's own, for the
    /// columns of [`ENCRYPTED`](crate::ENCRYPTED).
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        Self {
            db: db.into(),
            keys,
            others: LeftToOthers::default(),
        }
    }

    /// Leases up to `limit` of the jobs that are due at `now`, each of which
    /// counts a try, in the order they fell due.
    async fn lease_due(
        &self,
        now: Timestamp,
        lease_until: Timestamp,
        limit: usize,
        lease: Uuid,
    ) -> Result<Vec<JobRow>, AppError> {
        // SKIP LOCKED: concurrent claims each take different rows instead
        // of waiting for one another. Moving run_at is the lease. UPDATE ...
        // RETURNING has no order, so `due` keeps each row's due time for the
        // final ORDER BY. A time that no Timestamp holds, such as `infinity`,
        // which only somebody else writes, would fail the whole claim: a job
        // with one was queued now, or passed over never. So would a count of
        // tries that has no next one: that job is out of them.
        sqlx::query_as(concat!(
            "WITH due AS ( \
                 SELECT id AS due_id, run_at AS due_at FROM jobs.jobs \
                 WHERE run_at <= $1 \
                 ORDER BY run_at, id \
                 LIMIT $3 \
                 FOR UPDATE SKIP LOCKED \
             ), claimed AS ( \
                 UPDATE jobs.jobs SET run_at = $2, lease = $4, \
                     attempts = LEAST(attempts, 2147483646) + 1, \
                     enqueued_at = CASE WHEN enqueued_at > '-infinity' \
                         AND enqueued_at < '10000-01-01 00:00:00+00' \
                         THEN enqueued_at ELSE $1 END, \
                     passed_over_at = CASE WHEN passed_over_at > '-infinity' \
                         AND passed_over_at < '10000-01-01 00:00:00+00' \
                         THEN passed_over_at END \
                 FROM due WHERE id = due.due_id \
                 RETURNING ",
            job_columns!(),
            ", due.due_at \
             ) \
             SELECT ",
            job_columns!(),
            " FROM claimed ORDER BY due_at, id"
        ))
        .bind(PgTimestamp::from(now))
        .bind(PgTimestamp::from(lease_until))
        .bind(i64::try_from(limit).map_err(AppError::internal)?)
        .bind(lease)
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)
    }

    /// Gives each of `jobs`, with an id and for how long, back to the queue
    /// after `now`, without the try that `lease` counted.
    async fn set_aside(
        &self,
        jobs: &[(Uuid, TimeDelta)],
        lease: Uuid,
        now: Timestamp,
    ) -> Result<(), AppError> {
        let (ids, seconds): (Vec<Uuid>, Vec<i64>) = jobs
            .iter()
            .map(|(id, wait)| (*id, wait.num_seconds()))
            .collect();
        sqlx::query(
            "UPDATE jobs.jobs \
             SET run_at = $3 + make_interval(secs => aside.seconds), attempts = attempts - 1, \
                 lease = NULL \
             FROM UNNEST($1::uuid[], $2::bigint[]) AS aside (job_id, seconds) \
             WHERE id = aside.job_id AND lease = $4",
        )
        .bind(ids)
        .bind(seconds)
        .bind(PgTimestamp::from(now))
        .bind(lease)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    /// Takes the job with this id and lease out of the queue, and frees `key`,
    /// its unique key, with it: by a later statement alone, the key would stay
    /// with a job that is gone if an instance stopped between the two, or if
    /// only the answer to the first were lost. Returns whether it did.
    async fn complete_with_key(
        &self,
        id: Uuid,
        lease: Uuid,
        key: UniqueKey,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.writer().begin_with(BEGIN_WITH_KEY).await?;
        let removed: i64 = sqlx::query_scalar(
            "WITH removed AS ( \
                 DELETE FROM jobs.jobs WHERE id = $1 AND lease = $2 \
                 RETURNING id, kind \
             ), freed AS ( \
                 DELETE FROM jobs.unique_keys AS held USING removed \
                 WHERE held.kind = removed.kind AND held.job_id = removed.id \
                     AND (held.key_hash = $3 OR held.key_code = $4) \
             ) \
             SELECT count(*) FROM removed",
        )
        .bind(id)
        .bind(lease)
        .bind(key.hash().map(<[u8; 32]>::as_slice))
        .bind(key.code().map(<[u8; 32]>::as_slice))
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(removed == 1)
    }
}

/// Begins the end of a job and its unique key. Whatever locks the keys holds
/// up no job: once a statement has waited half a second for a lock, it fails
/// with [`LOCK_TIMEOUT`], and nothing has changed.
const BEGIN_WITH_KEY: &str = "BEGIN; \
     SET LOCAL lock_timeout = '500ms'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// The SQLSTATE of a statement that waited for longer than `lock_timeout`.
const LOCK_TIMEOUT: &str = "55P03";

#[derive(sqlx::FromRow)]
struct JobRow {
    id: Uuid,
    kind: String,
    payload: Option<String>,
    #[sqlx(try_from = "PgTimestamp")]
    run_at: Timestamp,
    attempts: i32,
    #[sqlx(try_from = "PgTimestamp")]
    enqueued_at: Timestamp,
    last_error: Option<String>,
    trace: Option<String>,
    passed_over_at: Option<PgTimestamp>,
    unique_key: Option<Vec<u8>>,
    encrypted_payload: Option<Vec<u8>>,
    encrypted_last_error: Option<Vec<u8>>,
    key_version: Option<i32>,
    unique_code: Option<Vec<u8>>,
    tenant_id: Option<Uuid>,
}

impl JobRow {
    /// The job, if it opens, for a claim with `patience`. A unique key that is
    /// not 32 bytes long, which no release writes, is left out: it then frees
    /// itself when it expires.
    async fn into_job(self, patience: &mut Patience<'_>) -> Result<QueuedJob, Closed> {
        // One at a time: a version that this instance cannot open says nothing
        // of the jobs that others encrypted.
        let opener = patience.opener(self.key_version).await?;
        let ties = ties(&self.kind, self.tenant_id.as_ref());
        let row = opener.row(self.id, self.key_version).tied_to(&ties);
        let payload = row
            .open_in_place(
                &PAYLOAD,
                self.encrypted_payload.as_deref(),
                self.payload.as_deref(),
            )?
            .ok_or_else(|| {
                let id = self.id;
                Closed::for_good(AppError::internal(format!("job {id} has no payload")))
            })?;
        let last_error = row.open_in_place(
            &LAST_ERROR,
            self.encrypted_last_error.as_deref(),
            self.last_error.as_deref(),
        )?;
        let unique_key =
            UniqueKey::from_kept(self.unique_key.as_deref(), self.unique_code.as_deref());
        Ok(QueuedJob::restore(
            JobId::from_uuid(self.id),
            self.kind,
            payload,
            self.run_at,
            count(self.attempts).map_err(Closed::for_good)?,
            self.enqueued_at,
            last_error,
            self.trace,
            self.passed_over_at.map(Timestamp::from),
        )
        .with_unique_key(unique_key)
        .in_tenant(self.tenant_id.and_then(TenantId::from_uuid)))
    }
}

#[async_trait]
impl JobQueue for PgJobQueue {
    async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
        let id = job.id().as_uuid();
        let tenant = job.tenant().map(TenantId::as_uuid);
        let ties = ties(job.kind(), tenant.as_ref());
        let sealer = self.keys.to_write().await?;
        let row = sealer.row(id).tied_to(&ties);
        let payload = row.seal_in_place(&PAYLOAD, job.payload())?;
        let last_error = job.last_error();
        let last_error = last_error.map(|error| row.seal_in_place(&LAST_ERROR, error));
        let last_error = last_error.transpose()?;
        let unique_key = as_kept(&self.keys, job.kind(), job.unique_key()).await?;
        // A job already here under this id stays as it is, with the claim
        // that holds it, if one does.
        let added = sqlx::query(concat!(
            "INSERT INTO jobs.jobs (",
            job_columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) \
             ON CONFLICT (id) DO NOTHING"
        ))
        .bind(id)
        .bind(job.kind())
        .bind(payload.readable)
        .bind(PgTimestamp::from(job.run_at()))
        .bind(column(job.attempts())?)
        .bind(PgTimestamp::from(job.enqueued_at()))
        .bind(last_error.as_ref().and_then(|error| error.readable))
        .bind(job.trace())
        .bind(job.passed_over_at().map(PgTimestamp::from))
        .bind(unique_key.and_then(|key| key.hash().copied()))
        .bind(payload.sealed)
        .bind(last_error.and_then(|error| error.sealed))
        .bind(row.version())
        .bind(unique_key.and_then(|key| key.code().copied()))
        .bind(tenant)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(added.rows_affected() == 1)
    }

    async fn claim(
        &self,
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError> {
        let lease = Uuid::now_v7();
        let mut claimed = Vec::new();
        let mut patience = Patience::new(&self.keys);
        // For the jobs, and for those that only another instance opens.
        let mut places = self.others.places(now, limit) as usize;
        while places > 0 {
            let wanted = places;
            let rows = match self.lease_due(now, lease_until, wanted, lease).await {
                Ok(rows) => rows,
                Err(err) if claimed.is_empty() => return Err(err),
                // The jobs that it holds run now, rather than once their
                // leases have run out.
                Err(err) => {
                    tracing::warn!(error = ?err, "a claim found no more; it keeps what it took");
                    break;
                }
            };
            let found = rows.len();
            let mut aside = Vec::new();
            let mut passed = false;
            for row in rows {
                let (id, kind) = (row.id, row.kind.clone());
                match row.into_job(&mut patience).await {
                    Ok(job) => {
                        claimed.push(ClaimedJob::new(job, Lease::new(lease.to_string())));
                        places -= 1;
                    }
                    Err(why) => {
                        why.log(id, &kind);
                        if why.only_here {
                            patience.met_others = true;
                            places -= 1;
                        } else {
                            passed |= patience.passes(id);
                        }
                        aside.push((id, why.aside_for));
                    }
                }
            }
            if aside.is_empty() {
                break;
            }
            // Otherwise each comes back once its lease has run out, a try
            // older.
            if let Err(err) = self.set_aside(&aside, lease, now).await {
                tracing::warn!(error = ?err, "could not set aside jobs that do not open");
                break;
            }
            // The next claim goes on from there.
            if found < wanted || !passed {
                break;
            }
        }
        self.others.learn(now, patience.met_others, claimed.len());
        Ok(claimed)
    }

    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
        let (id, lease) = (job.job().id().as_uuid(), lease(job)?);
        if let Some(key) = job.job().unique_key() {
            // By the form that the job carries alone, where the other cannot
            // be told now: the caller releases the key next.
            let kind = job.job().kind();
            let key = with_code(&self.keys, kind, key).await.unwrap_or(key);
            match self.complete_with_key(id, lease, key).await {
                // The job leaves alone, and the caller releases its key next.
                // After any other failure, the job may be gone: the statement
                // below would then find nothing, and this would say that
                // another claim holds it.
                Err(sqlx::Error::Database(err)) if err.code().as_deref() == Some(LOCK_TIMEOUT) => {}
                ended => return ended.map_err(AppError::internal),
            }
        }
        let removed = sqlx::query("DELETE FROM jobs.jobs WHERE id = $1 AND lease = $2")
            .bind(id)
            .bind(lease)
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(removed.rows_affected() == 1)
    }

    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        error: &str,
    ) -> Result<(), AppError> {
        let (lease, job) = (lease(job)?, job.job());
        let id = job.id().as_uuid();
        let tenant = job.tenant().map(TenantId::as_uuid);
        let ties = ties(job.kind(), tenant.as_ref());
        let sealer = self.keys.to_write().await?;
        let row = sealer.row(id).tied_to(&ties);
        // Both, since a row has one version of the key.
        let payload = row.seal_in_place(&PAYLOAD, job.payload())?;
        let error = row.seal_in_place(&LAST_ERROR, error)?;
        let unique_key = as_kept(&self.keys, job.kind(), job.unique_key()).await?;
        sqlx::query(
            "UPDATE jobs.jobs \
             SET run_at = $3, last_error = $4, passed_over_at = NULL, lease = NULL, \
                 payload = $5, encrypted_payload = $6, encrypted_last_error = $7, \
                 key_version = $8, unique_key = $9, unique_code = $10 \
             WHERE id = $1 AND lease = $2",
        )
        .bind(id)
        .bind(lease)
        .bind(PgTimestamp::from(run_at))
        .bind(error.readable)
        .bind(payload.readable)
        .bind(payload.sealed)
        .bind(error.sealed)
        .bind(row.version())
        .bind(unique_key.and_then(|key| key.hash().copied()))
        .bind(unique_key.and_then(|key| key.code().copied()))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        since: Option<Timestamp>,
    ) -> Result<(), AppError> {
        // The claim counted a try, which this takes back.
        sqlx::query(
            "UPDATE jobs.jobs \
             SET run_at = $3, attempts = attempts - 1, passed_over_at = $4, lease = NULL \
             WHERE id = $1 AND lease = $2",
        )
        .bind(job.job().id().as_uuid())
        .bind(lease(job)?)
        .bind(PgTimestamp::from(run_at))
        .bind(since.map(PgTimestamp::from))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError> {
        // In the order of jobs_due_idx, so that the job due the longest is
        // among those counted. From the writer: a replica that lags would
        // show jobs that have run since as jobs that wait.
        let due = sqlx::query_as::<_, (i64, Option<PgTimestamp>)>(
            "SELECT count(*), min(run_at) FROM ( \
                 SELECT run_at FROM jobs.jobs WHERE run_at <= $1 ORDER BY run_at LIMIT $2 \
             ) AS due",
        )
        .bind(PgTimestamp::from(now))
        .bind(MOST_COUNTED);
        let (due, first) = count_rows(self.db.writer(), due).await?;
        Ok(Backlog {
            due: u64::try_from(due).map_err(AppError::internal)?,
            longest_wait: Some(
                first.map_or(TimeDelta::zero(), |first| now - Timestamp::from(first)),
            ),
        })
    }
}

/// The most rows that a count reads. Every process counts at each export of
/// its metrics: this keeps that quick, however many jobs wait or died.
const MOST_COUNTED: i64 = 100_000;

/// Begins a count. The database ends it by itself once it has taken 2
/// seconds, as when a migration locks the table. Given up on from here
/// alone, it would hold its connection until the lock ends.
const BEGIN_COUNT: &str = "BEGIN READ ONLY; \
     SET LOCAL statement_timeout = '2s'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// The one row that `count` answers.
async fn count_rows<T>(
    connections: Connections<'_>,
    count: QueryAs<'_, Postgres, T, PgArguments>,
) -> Result<T, AppError>
where
    T: for<'r> FromRow<'r, PgRow> + Send + Unpin,
{
    let mut tx = connections
        .begin_with(BEGIN_COUNT)
        .await
        .map_err(AppError::internal)?;
    let counted = count
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
    tx.commit().await.map_err(AppError::internal)?;
    Ok(counted)
}

/// How long a change to the unique keys may take, the wait for a
/// connection included.
const KEYS_ANSWER_WITHIN: Duration = Duration::from_secs(3);

/// Begins a change to the unique keys. The database ends it by itself once
/// its statement has taken 2 seconds, as when it waits for a lock, or once
/// nothing has followed for as long, as when its instance is gone. Given up
/// on from here alone, a statement would hold its connection until the lock
/// ends, and could then go through after all.
const BEGIN_CHANGE: &str = "BEGIN; \
     SET LOCAL statement_timeout = '2s'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// [`UniqueKeys`] backed by the `jobs.unique_keys` table, whatever queue
/// the jobs wait in. Instances that take a key at once give it to one job:
/// the unique indexes on the kind and the key's hash, and on the kind and its
/// code, decide.
///
/// A row holds the code alone, which nobody makes without the module's key
/// (ADR 0184), or, as `APP_ENCRYPTION` says, the hash as well, or alone. It is
/// found by either, whatever this instance writes: another release, or this
/// one before a change of that setting, may have written the other.
#[derive(Debug, Clone)]
pub struct PgUniqueKeys {
    db: Database,
    keys: ModuleKeys,
    /// Held by a change while it is made again in the background. However
    /// many wait for that, they take one connection at most from a pool that
    /// other modules may share.
    again: Arc<Mutex<()>>,
}

impl PgUniqueKeys {
    /// The unique keys in `db`, whose codes `keys` make: the module's own.
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        Self {
            db: db.into(),
            keys,
            again: Arc::default(),
        }
    }

    /// Gives `key` to `job` if it is free. Returns the job that holds it
    /// then, and whether that job is queued.
    async fn take_if_free(
        &self,
        kind: &str,
        key: UniqueKey,
        job: JobId,
        now: Timestamp,
        until: Timestamp,
    ) -> Result<(JobId, bool), AppError> {
        answer(async {
            let key = with_code(&self.keys, kind, key).await?;
            // Another job may take it, or free it, between two statements: it
            // is there, or not, for the next look.
            for _ in 0..TAKES {
                if let Some(taken) = self.look_and_take(kind, key, job, now, until).await? {
                    return Ok(taken);
                }
            }
            Err(AppError::internal(
                "a unique key was taken and freed again each time that this looked for its job",
            ))
        })
        .await
    }

    /// As [`take_if_free`](Self::take_if_free), or `None` where another job
    /// took the key between the look and the take.
    async fn look_and_take(
        &self,
        kind: &str,
        key: UniqueKey,
        job: JobId,
        now: Timestamp,
        until: Timestamp,
    ) -> Result<Option<(JobId, bool)>, AppError> {
        let (hash, code) = (key.hash().copied(), key.code().copied());
        let begun = self.db.writer().begin_with(BEGIN_CHANGE).await;
        let mut tx = begun.map_err(AppError::internal)?;
        // Locked, so that a job that takes the row over at this moment has
        // done so, or finds it as this leaves it. One row, unless instances
        // wrote it in one form each: any that has not expired counts.
        let held: Option<(Uuid, bool, bool)> = sqlx::query_as(
            "SELECT job_id, queued, expires_at > $4 FROM jobs.unique_keys \
             WHERE kind = $1 AND (key_hash = $2 OR key_code = $3) \
             ORDER BY expires_at DESC FOR UPDATE",
        )
        .bind(kind)
        .bind(hash)
        .bind(code)
        .bind(PgTimestamp::from(now))
        .fetch_optional(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        match held {
            Some((holder, queued, true)) => {
                tx.commit().await.map_err(AppError::internal)?;
                return Ok(Some((JobId::from_uuid(holder), queued)));
            }
            Some((_, _, false)) => {
                sqlx::query(
                    "DELETE FROM jobs.unique_keys \
                     WHERE kind = $1 AND (key_hash = $2 OR key_code = $3) AND expires_at <= $4",
                )
                .bind(kind)
                .bind(hash)
                .bind(code)
                .bind(PgTimestamp::from(now))
                .execute(&mut *tx)
                .await
                .map_err(AppError::internal)?;
            }
            None => {}
        }
        let kept = match self.keys.mode() {
            EncryptionMode::On => key.by_its_code(),
            EncryptionMode::Both | EncryptionMode::Off => key,
        };
        let taken = sqlx::query(
            "INSERT INTO jobs.unique_keys \
                 (id, kind, key_hash, key_code, job_id, queued, expires_at) \
             VALUES ($1, $2, $3, $4, $5, false, $6) \
             ON CONFLICT DO NOTHING",
        )
        .bind(Uuid::now_v7())
        .bind(kind)
        .bind(kept.hash().copied())
        .bind(kept.code().copied())
        .bind(job.as_uuid())
        .bind(PgTimestamp::from(until))
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok((taken.rows_affected() == 1).then_some((job, false)))
    }

    /// Makes `change`. If the database does not answer, fails, and goes on
    /// trying in the background.
    async fn make(&self, change: KeyChange) -> Result<(), AppError> {
        let made = self.try_to_make(&change).await;
        if made.is_err() {
            self.make_later(change);
        }
        made
    }

    /// Makes `change` in the background: a second from now, then twice as
    /// long after each failure, for about four minutes, which is longer than
    /// a failover takes. An instance that stops meanwhile leaves the keys to
    /// expire when they would have.
    fn make_later(&self, change: KeyChange) {
        let keys = self.clone();
        tokio::spawn(async move {
            for failures in 0..8 {
                tokio::time::sleep(Duration::from_secs(1 << failures)).await;
                let _turn = keys.again.lock().await;
                if keys.try_to_make(&change).await.is_ok() {
                    return;
                }
            }
        });
    }

    async fn try_to_make(&self, change: &KeyChange) -> Result<(), AppError> {
        answer(async {
            let mut held = Vec::new();
            for (kind, key, job) in &change.held {
                held.push((
                    kind,
                    with_code(&self.keys, kind, *key).await?,
                    job.as_uuid(),
                ));
            }
            let kinds: Vec<&str> = held.iter().map(|(kind, ..)| kind.as_str()).collect();
            let hashes: Vec<_> = held.iter().map(|(_, key, _)| key.hash().copied()).collect();
            let codes: Vec<_> = held.iter().map(|(_, key, _)| key.code().copied()).collect();
            let jobs: Vec<Uuid> = held.iter().map(|(.., job)| *job).collect();
            // Two changes to the same keys, as by two claims that SQS hands
            // the same jobs, may lock their rows in another order: Postgres
            // then fails one, which is made again a second later.
            //
            // A row that was written in one form gets the other here, unless
            // another row has it, as `APP_ENCRYPTION` says: so it is found by
            // both while a release from before runs, and by its code alone
            // once none does.
            let statement = match change.until {
                Some(_) => sqlx::query(
                    "UPDATE jobs.unique_keys AS held \
                     SET queued = true, expires_at = GREATEST(held.expires_at, $5), \
                         key_code = COALESCE(held.key_code, kept.free_code), \
                         key_hash = CASE \
                             WHEN $6 AND COALESCE(held.key_code, kept.free_code) IS NOT NULL \
                             THEN NULL ELSE held.key_hash END \
                     FROM ( \
                         SELECT job.*, CASE WHEN other.id IS NULL THEN job.key_code END \
                                       AS free_code \
                         FROM UNNEST($1::text[], $2::bytea[], $3::bytea[], $4::uuid[]) \
                             AS job (kind, key_hash, key_code, job_id) \
                         LEFT JOIN jobs.unique_keys AS other \
                             ON other.kind = job.kind AND other.key_code = job.key_code \
                     ) AS kept \
                     WHERE held.kind = kept.kind AND held.job_id = kept.job_id \
                         AND (held.key_hash = kept.key_hash OR held.key_code = kept.key_code)",
                ),
                None => sqlx::query(
                    "DELETE FROM jobs.unique_keys AS held \
                     USING UNNEST($1::text[], $2::bytea[], $3::bytea[], $4::uuid[]) \
                         AS freed (kind, key_hash, key_code, job_id) \
                     WHERE held.kind = freed.kind AND held.job_id = freed.job_id \
                         AND (held.key_hash = freed.key_hash OR held.key_code = freed.key_code)",
                ),
            };
            let statement = statement.bind(kinds).bind(hashes).bind(codes).bind(jobs);
            let statement = match change.until {
                Some(until) => statement
                    .bind(PgTimestamp::from(until))
                    .bind(self.keys.mode() == EncryptionMode::On),
                None => statement,
            };
            let made = async {
                let mut tx = self.db.writer().begin_with(BEGIN_CHANGE).await?;
                statement.execute(&mut *tx).await?;
                tx.commit().await
            };
            made.await.map_err(AppError::internal)
        })
        .await
    }
}

/// How often one take of a key begins again where another job was between its
/// look and its take.
const TAKES: usize = 10;

/// A change to keys that jobs hold: each kind, key and job of `held` is kept
/// until `until`, as of a job that is queued, or freed if there is no
/// `until`. It leaves alone a key that the job it names no longer holds, so
/// it may be made late, or twice.
struct KeyChange {
    held: Vec<(String, UniqueKey, JobId)>,
    until: Option<Timestamp>,
}

impl KeyChange {
    fn new(held: &[(&str, UniqueKey, JobId)], until: Option<Timestamp>) -> Self {
        let held = held
            .iter()
            .map(|(kind, key, job)| ((*kind).to_owned(), *key, *job))
            .collect();
        Self { held, until }
    }
}

/// What `change` answers, or an error once it has taken
/// [`KEYS_ANSWER_WITHIN`], as when a failover leaves its connection silent.
/// A worker keeps the keys of the jobs it claimed before it runs them, so
/// waiting for good would hold back every job, from any queue.
async fn answer<T>(change: impl Future<Output = Result<T, AppError>>) -> Result<T, AppError> {
    tokio::time::timeout(KEYS_ANSWER_WITHIN, change)
        .await
        .map_err(|_| {
            AppError::internal(format!(
                "the jobs database did not answer within {}s",
                KEYS_ANSWER_WITHIN.as_secs()
            ))
        })?
}

#[async_trait]
impl UniqueKeys for PgUniqueKeys {
    async fn take(
        &self,
        kind: &str,
        key: UniqueKey,
        job: JobId,
        now: Timestamp,
        until: Timestamp,
    ) -> Result<JobId, AppError> {
        let mut wait = Wait::new();
        loop {
            // The other job's key may expire meanwhile.
            let now = now + wait.so_far();
            let taken = self.take_if_free(kind, key, job, now, until).await;
            let (holder, queued) = taken.inspect_err(|_| {
                // The key may be taken all the same, and only the answer lost.
                self.make_later(KeyChange::new(&[(kind, key, job)], None));
            })?;
            if holder == job || queued {
                return Ok(holder);
            }
            wait.for_the_queuing_of(holder).await?;
        }
    }

    async fn refresh(
        &self,
        held: &[(&str, UniqueKey, JobId)],
        until: Timestamp,
    ) -> Result<(), AppError> {
        self.make(KeyChange::new(held, Some(until))).await
    }

    async fn release(&self, held: &[(&str, UniqueKey, JobId)]) -> Result<(), AppError> {
        self.make(KeyChange::new(held, None)).await
    }

    async fn delete_expired_before(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
        // In the order of unique_keys_expires_at_idx. SKIP LOCKED: whoever
        // takes or keeps a key at this moment decides what becomes of it.
        let deleted = sqlx::query(
            "WITH expired AS ( \
                 SELECT id FROM jobs.unique_keys \
                 WHERE expires_at < $1 \
                 ORDER BY expires_at \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             DELETE FROM jobs.unique_keys USING expired \
             WHERE jobs.unique_keys.id = expired.id",
        )
        .bind(PgTimestamp::from(before))
        .bind(i64::from(limit))
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}

/// The module's records of changes (ADR 0049).
const CHANGES: &str = "jobs.changes";

/// [`DeadJobRepository`] backed by the `jobs.dead_jobs` table, and
/// [`ChangeLog`] by `jobs.changes`.
///
/// What a dead job carries, and why it died, is encrypted as in the queue, for
/// the row that it is in here. [`find`](DeadJobRepository::find) fails for one
/// that does not open, so that nobody retries it, and a
/// [list](DeadJobRepository::list) leaves it out, with others in its place.
/// The log names it. The list does not even read one with a time that
/// [`Timestamp`] does not hold, such as `infinity`, which Bento gives none,
/// since no page could go on after it.
#[derive(Debug, Clone)]
pub struct PgDeadJobRepository {
    db: Database,
    keys: ModuleKeys,
}

impl PgDeadJobRepository {
    /// The dead jobs in `db`, which `keys` encrypt: the module's own, for the
    /// columns of [`ENCRYPTED`](crate::ENCRYPTED).
    pub fn new(db: impl Into<Database>, keys: ModuleKeys) -> Self {
        Self {
            db: db.into(),
            keys,
        }
    }
}

macro_rules! dead_columns {
    () => {
        "id, kind, payload, attempts, enqueued_at, died_at, error, trace, encrypted_payload, \
         encrypted_error, key_version, tenant_id"
    };
}

#[derive(sqlx::FromRow)]
struct DeadRow {
    id: Uuid,
    kind: String,
    payload: Option<String>,
    attempts: i32,
    #[sqlx(try_from = "PgTimestamp")]
    enqueued_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    died_at: Timestamp,
    error: Option<String>,
    trace: Option<String>,
    encrypted_payload: Option<Vec<u8>>,
    encrypted_error: Option<Vec<u8>>,
    key_version: Option<i32>,
    tenant_id: Option<Uuid>,
}

impl DeadRow {
    fn into_dead(self, keys: &Opener) -> Result<DeadJob, AppError> {
        let none = |column| {
            let id = self.id;
            AppError::internal(format!("jobs.dead_jobs row {id} has no {column}"))
        };
        let ties = ties(&self.kind, self.tenant_id.as_ref());
        let row = keys.row(self.id, self.key_version).tied_to(&ties);
        let payload = row.open_in_place(
            &DEAD_PAYLOAD,
            self.encrypted_payload.as_deref(),
            self.payload.as_deref(),
        )?;
        let error = row.open_in_place(
            &DEAD_ERROR,
            self.encrypted_error.as_deref(),
            self.error.as_deref(),
        )?;
        Ok(DeadJob::restore(
            JobId::from_uuid(self.id),
            self.kind.clone(),
            payload.ok_or_else(|| none("payload"))?,
            count(self.attempts)?,
            self.enqueued_at,
            self.died_at,
            error.ok_or_else(|| none("error"))?,
            self.trace,
        )
        .in_tenant(self.tenant_id.and_then(TenantId::from_uuid)))
    }
}

#[async_trait]
impl DeadJobRepository for PgDeadJobRepository {
    async fn insert(&self, job: &DeadJob) -> Result<(), AppError> {
        let id = job.id().as_uuid();
        let tenant = job.tenant().map(TenantId::as_uuid);
        let ties = ties(job.kind(), tenant.as_ref());
        let sealer = self.keys.to_write().await?;
        let row = sealer.row(id).tied_to(&ties);
        let payload = row.seal_in_place(&DEAD_PAYLOAD, job.payload())?;
        let error = row.seal_in_place(&DEAD_ERROR, job.error())?;
        sqlx::query(concat!(
            "INSERT INTO jobs.dead_jobs (",
            dead_columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) \
             ON CONFLICT (id) DO UPDATE SET kind = EXCLUDED.kind, payload = EXCLUDED.payload, \
             attempts = EXCLUDED.attempts, enqueued_at = EXCLUDED.enqueued_at, \
             died_at = EXCLUDED.died_at, error = EXCLUDED.error, trace = EXCLUDED.trace, \
             encrypted_payload = EXCLUDED.encrypted_payload, \
             encrypted_error = EXCLUDED.encrypted_error, key_version = EXCLUDED.key_version, \
             tenant_id = EXCLUDED.tenant_id"
        ))
        .bind(id)
        .bind(job.kind())
        .bind(payload.readable)
        .bind(column(job.attempts())?)
        .bind(PgTimestamp::from(job.enqueued_at()))
        .bind(PgTimestamp::from(job.died_at()))
        .bind(error.readable)
        .bind(job.trace())
        .bind(payload.sealed)
        .bind(error.sealed)
        .bind(row.version())
        .bind(tenant)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn find(&self, id: JobId) -> Result<Option<DeadJob>, AppError> {
        // From the writer: retrying and deleting act on what this finds.
        let row: Option<DeadRow> = sqlx::query_as(concat!(
            "SELECT ",
            dead_columns!(),
            " FROM jobs.dead_jobs WHERE id = $1"
        ))
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        // An admin decides on what this shows, and somebody who can create an
        // operator in the database chooses what a query finds (ADR 0182).
        if row.id != id.as_uuid() {
            let table = "jobs.dead_jobs";
            return Err(KeysError::AnotherRow { table }.into());
        }
        let keys = self.keys.to_read([row.key_version]).await?;
        row.into_dead(&keys).map(Some)
    }

    async fn is_dead(&self, id: JobId) -> Result<bool, AppError> {
        // From the writer: a job that a replica has yet to hear of as dead
        // would keep its delivery from being taken again.
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM jobs.dead_jobs WHERE id = $1)")
            .bind(id.as_uuid())
            .fetch_one(self.db.writer())
            .await
            .map_err(AppError::internal)
    }

    async fn list(&self, kind: Option<&str>, page: PageRequest) -> Result<Page<DeadJob>, AppError> {
        let wanted = page.fetch() as usize;
        let mut jobs = Vec::new();
        let mut next = page.clone();
        loop {
            let mut query = QueryBuilder::new(concat!(
                "SELECT ",
                dead_columns!(),
                " FROM jobs.dead_jobs \
                 WHERE died_at > '-infinity' AND died_at < '10000-01-01 00:00:00+00' \
                   AND enqueued_at > '-infinity' AND enqueued_at < '10000-01-01 00:00:00+00'"
            ));
            if let Some(kind) = kind {
                query.push(" AND ");
                push_equals(&mut query, "kind", kind);
            }
            push_page(&mut query, &next, ("died_at", "id"), true)?;
            let rows: Vec<DeadRow> = query
                .build_query_as()
                .fetch_all(self.db.reader())
                .await
                .map_err(AppError::internal)?;
            let last = rows.last().filter(|_| rows.len() == wanted);
            let last = last.map(|row| TimeAndId::new(row.died_at, row.id).to_cursor());
            let versions = rows.iter().map(|row| row.key_version);
            let keys = self.keys.to_read(versions).await?;
            for row in rows {
                let (id, kind) = (row.id, row.kind.clone());
                match row.into_dead(&keys) {
                    Ok(job) => jobs.push(job),
                    Err(broken) => tracing::error!(
                        error = broken.source(),
                        job.id = %id,
                        job.kind = kind,
                        "a dead job was left out of the list, since its row does not open"
                    ),
                }
            }
            let Some(last) = last.filter(|_| jobs.len() < wanted) else {
                jobs.truncate(wanted);
                return Ok(page.page(jobs, sort_key));
            };
            next = match page.direction() {
                Direction::Forward => PageRequest::after(last, page.limit())?,
                Direction::Backward => PageRequest::before(last, page.limit())?,
            };
        }
    }

    async fn count(&self) -> Result<u64, AppError> {
        let dead = sqlx::query_as::<_, (i64,)>(
            "SELECT count(*) FROM (SELECT 1 FROM jobs.dead_jobs LIMIT $1) AS dead",
        )
        .bind(MOST_COUNTED);
        let (dead,) = count_rows(self.db.reader(), dead).await?;
        u64::try_from(dead).map_err(AppError::internal)
    }

    async fn delete(&self, id: JobId, change: &Change) -> Result<(), AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let deleted = sqlx::query("DELETE FROM jobs.dead_jobs WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        if deleted.rows_affected() == 0 {
            return Err(JobsError::NotFound.into());
        }
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)
    }

    async fn forget(&self, job: &DeadJob) -> Result<bool, AppError> {
        // When it died says which death it is: a job that died again since
        // was kept with a later time, in place of this one.
        let deleted = sqlx::query("DELETE FROM jobs.dead_jobs WHERE id = $1 AND died_at = $2")
            .bind(job.id().as_uuid())
            .bind(PgTimestamp::from(job.died_at()))
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(deleted.rows_affected() == 1)
    }

    async fn forget_retried(&self, job: &DeadJob, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let deleted = sqlx::query("DELETE FROM jobs.dead_jobs WHERE id = $1 AND died_at = $2")
            .bind(job.id().as_uuid())
            .bind(PgTimestamp::from(job.died_at()))
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(deleted.rows_affected() == 1)
    }

    async fn delete_died_before(
        &self,
        before: Timestamp,
        kept: &[&str],
        limit: u32,
    ) -> Result<u64, AppError> {
        // In the order of dead_jobs_died_idx, passing over the kinds kept
        // before the limit counts. SKIP LOCKED: a retry or a death that
        // holds a row keeps it until the next sweep.
        let deleted = sqlx::query(
            "WITH old AS ( \
                 SELECT id FROM jobs.dead_jobs \
                 WHERE died_at < $1 AND kind <> ALL($3) \
                 ORDER BY died_at, id \
                 LIMIT $2 \
                 FOR UPDATE SKIP LOCKED \
             ) \
             DELETE FROM jobs.dead_jobs USING old WHERE jobs.dead_jobs.id = old.id",
        )
        .bind(PgTimestamp::from(before))
        .bind(i64::from(limit))
        .bind(kept)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(deleted.rows_affected())
    }
}

/// A dead job's place in the list: when it died, then its id.
pub(crate) fn sort_key(job: &DeadJob) -> TimeAndId {
    // To the microsecond, as Postgres keeps it, so that in memory the list
    // is in the same order, with the same cursors.
    TimeAndId::new(job.died_at().trunc_subsecs(6), job.id().as_uuid())
}

/// The lease a claim of this queue made.
fn lease(job: &ClaimedJob) -> Result<Uuid, AppError> {
    Uuid::parse_str(job.lease().as_str()).map_err(AppError::internal)
}

fn count(attempts: i32) -> Result<u32, AppError> {
    u32::try_from(attempts).map_err(AppError::internal)
}

fn column(attempts: u32) -> Result<i32, AppError> {
    i32::try_from(attempts).map_err(AppError::internal)
}

#[async_trait]
impl ChangeLog for PgDeadJobRepository {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        list_changes(self.db.reader(), CHANGES, filter, &page).await
    }
}
