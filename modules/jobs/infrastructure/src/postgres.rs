use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use jobs_domain::{
    Backlog, ChangeLog, ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, JobsError, Lease,
    QueuedJob, UniqueKey, UniqueKeys,
};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId, TimeDelta, Timestamp};
use platform::database::{Database, PgTimestamp, list_changes, push_page, record_change};
use sqlx::{
    FromRow, PgPool, Postgres, QueryBuilder,
    postgres::{PgArguments, PgRow},
    query::QueryAs,
};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::wait::Wait;

/// [`JobQueue`] backed by the `jobs.jobs` table. Workers on any number of
/// servers claim from it side by side: `FOR UPDATE SKIP LOCKED` gives each
/// claim jobs that no other claim is taking.
#[derive(Debug, Clone)]
pub struct PgJobQueue {
    db: Database,
}

impl PgJobQueue {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }

    /// Takes the job with this id and lease out of the queue, and frees its
    /// unique key with it: by a later statement alone, the key would stay
    /// with a job that is gone if an instance stopped between the two, or if
    /// only the answer to the first were lost. Returns whether it did.
    async fn complete_with_key(&self, id: Uuid, lease: Uuid) -> Result<bool, sqlx::Error> {
        let mut tx = self.db.writer().begin_with(BEGIN_WITH_KEY).await?;
        let removed: i64 = sqlx::query_scalar(
            "WITH removed AS ( \
                 DELETE FROM jobs.jobs WHERE id = $1 AND lease = $2 \
                 RETURNING id, kind, unique_key \
             ), freed AS ( \
                 DELETE FROM jobs.unique_keys AS held USING removed \
                 WHERE held.kind = removed.kind AND held.key_hash = removed.unique_key \
                     AND held.job_id = removed.id \
             ) \
             SELECT count(*) FROM removed",
        )
        .bind(id)
        .bind(lease)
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

macro_rules! job_columns {
    () => {
        "id, kind, payload, run_at, attempts, enqueued_at, last_error, trace, passed_over_at, \
         unique_key"
    };
}

#[derive(sqlx::FromRow)]
struct JobRow {
    id: Uuid,
    kind: String,
    payload: String,
    #[sqlx(try_from = "PgTimestamp")]
    run_at: Timestamp,
    attempts: i32,
    #[sqlx(try_from = "PgTimestamp")]
    enqueued_at: Timestamp,
    last_error: Option<String>,
    trace: Option<String>,
    passed_over_at: Option<PgTimestamp>,
    unique_key: Option<Vec<u8>>,
}

impl JobRow {
    fn into_job(self) -> Result<QueuedJob, AppError> {
        let unique_key = self.unique_key.as_deref().map(key_hash).transpose()?;
        Ok(QueuedJob::restore(
            JobId::from_uuid(self.id),
            self.kind,
            self.payload,
            self.run_at,
            count(self.attempts)?,
            self.enqueued_at,
            self.last_error,
            self.trace,
            self.passed_over_at.map(Timestamp::from),
        )
        .with_unique_key(unique_key))
    }
}

/// A stored key's hash.
fn key_hash(bytes: &[u8]) -> Result<UniqueKey, AppError> {
    UniqueKey::from_slice(bytes).ok_or_else(|| {
        AppError::internal(format!(
            "a unique key's hash is {} bytes, not 32",
            bytes.len()
        ))
    })
}

#[async_trait]
impl JobQueue for PgJobQueue {
    async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
        // A job already here under this id stays as it is, with the claim
        // that holds it, if one does.
        let added = sqlx::query(concat!(
            "INSERT INTO jobs.jobs (",
            job_columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) ON CONFLICT (id) DO NOTHING"
        ))
        .bind(job.id().as_uuid())
        .bind(job.kind())
        .bind(job.payload())
        .bind(PgTimestamp::from(job.run_at()))
        .bind(column(job.attempts())?)
        .bind(PgTimestamp::from(job.enqueued_at()))
        .bind(job.last_error())
        .bind(job.trace())
        .bind(job.passed_over_at().map(PgTimestamp::from))
        .bind(job.unique_key().map(|key| key.as_bytes().to_vec()))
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
        // SKIP LOCKED: concurrent claims each take different rows instead
        // of waiting for one another. Moving run_at is the lease. UPDATE ...
        // RETURNING has no order, so `due` keeps each row's due time for the
        // final ORDER BY.
        let lease = Uuid::now_v7();
        let rows = sqlx::query_as::<_, JobRow>(concat!(
            "WITH due AS ( \
                 SELECT id AS due_id, run_at AS due_at FROM jobs.jobs \
                 WHERE run_at <= $1 \
                 ORDER BY run_at, id \
                 LIMIT $3 \
                 FOR UPDATE SKIP LOCKED \
             ), claimed AS ( \
                 UPDATE jobs.jobs SET run_at = $2, attempts = attempts + 1, lease = $4 \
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
        .bind(i64::from(limit))
        .bind(lease)
        .fetch_all(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        let lease = Lease::new(lease.to_string());
        rows.into_iter()
            .map(|row| Ok(ClaimedJob::new(row.into_job()?, lease.clone())))
            .collect()
    }

    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
        let (id, lease) = (job.job().id().as_uuid(), lease(job)?);
        if job.job().unique_key().is_some() {
            match self.complete_with_key(id, lease).await {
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
        sqlx::query(
            "UPDATE jobs.jobs \
             SET run_at = $3, last_error = $4, passed_over_at = NULL, lease = NULL \
             WHERE id = $1 AND lease = $2",
        )
        .bind(job.job().id().as_uuid())
        .bind(lease(job)?)
        .bind(PgTimestamp::from(run_at))
        .bind(error)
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
    pool: &PgPool,
    count: QueryAs<'_, Postgres, T, PgArguments>,
) -> Result<T, AppError>
where
    T: for<'r> FromRow<'r, PgRow> + Send + Unpin,
{
    let mut tx = pool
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
/// the jobs wait in. Each change is one statement, so instances that take a
/// key at once give it to one job: the unique index on the kind and the
/// key's hash decides.
#[derive(Debug, Clone)]
pub struct PgUniqueKeys {
    db: Database,
    /// Held by a change while it is made again in the background. However
    /// many wait for that, they take one connection at most from a pool that
    /// other modules may share.
    again: Arc<Mutex<()>>,
}

impl PgUniqueKeys {
    pub fn new(db: impl Into<Database>) -> Self {
        Self {
            db: db.into(),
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
        let (holder, queued) = answer(async {
            let mut tx = self.db.writer().begin_with(BEGIN_CHANGE).await?;
            // A key held already is updated to itself, which locks its row
            // and returns its holder, unless it has expired: then it is
            // taken over.
            let taken = sqlx::query_as::<_, (Uuid, bool)>(
                "INSERT INTO jobs.unique_keys AS held \
                     (id, kind, key_hash, job_id, queued, expires_at) \
                 VALUES ($1, $2, $3, $4, false, $5) \
                 ON CONFLICT (kind, key_hash) DO UPDATE SET \
                     job_id = CASE WHEN held.expires_at <= $6 THEN EXCLUDED.job_id \
                         ELSE held.job_id END, \
                     queued = held.queued AND held.expires_at > $6, \
                     expires_at = CASE WHEN held.expires_at <= $6 THEN EXCLUDED.expires_at \
                         ELSE held.expires_at END \
                 RETURNING job_id, queued",
            )
            .bind(Uuid::now_v7())
            .bind(kind)
            .bind(key.as_bytes().as_slice())
            .bind(job.as_uuid())
            .bind(PgTimestamp::from(until))
            .bind(PgTimestamp::from(now))
            .fetch_one(&mut *tx)
            .await?;
            tx.commit().await?;
            Ok(taken)
        })
        .await?;
        Ok((JobId::from_uuid(holder), queued))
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
        let (kinds, hashes, jobs): (Vec<&str>, Vec<&[u8]>, Vec<Uuid>) = change
            .held
            .iter()
            .map(|(kind, key, job)| (kind.as_str(), key.as_bytes().as_slice(), job.as_uuid()))
            .collect();
        // Two changes to the same keys, as by two claims that SQS hands the
        // same jobs, may lock their rows in another order: Postgres then
        // fails one, which is made again a second later.
        let statement = match change.until {
            Some(until) => sqlx::query(
                "UPDATE jobs.unique_keys AS held \
                 SET queued = true, expires_at = GREATEST(held.expires_at, $4) \
                 FROM UNNEST($1::text[], $2::bytea[], $3::uuid[]) \
                     AS kept (kind, key_hash, job_id) \
                 WHERE held.kind = kept.kind AND held.key_hash = kept.key_hash \
                     AND held.job_id = kept.job_id",
            )
            .bind(kinds)
            .bind(hashes)
            .bind(jobs)
            .bind(PgTimestamp::from(until)),
            None => sqlx::query(
                "DELETE FROM jobs.unique_keys AS held \
                 USING UNNEST($1::text[], $2::bytea[], $3::uuid[]) \
                     AS freed (kind, key_hash, job_id) \
                 WHERE held.kind = freed.kind AND held.key_hash = freed.key_hash \
                     AND held.job_id = freed.job_id",
            )
            .bind(kinds)
            .bind(hashes)
            .bind(jobs),
        };
        answer(async {
            let mut tx = self.db.writer().begin_with(BEGIN_CHANGE).await?;
            statement.execute(&mut *tx).await?;
            tx.commit().await
        })
        .await
    }
}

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
async fn answer<T>(change: impl Future<Output = Result<T, sqlx::Error>>) -> Result<T, AppError> {
    tokio::time::timeout(KEYS_ANSWER_WITHIN, change)
        .await
        .map_err(|_| {
            AppError::internal(format!(
                "the jobs database did not answer within {}s",
                KEYS_ANSWER_WITHIN.as_secs()
            ))
        })?
        .map_err(AppError::internal)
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
}

/// The module's records of changes (ADR 0049).
const CHANGES: &str = "jobs.changes";

/// [`DeadJobRepository`] backed by the `jobs.dead_jobs` table, and
/// [`ChangeLog`] by `jobs.changes`.
#[derive(Debug, Clone)]
pub struct PgDeadJobRepository {
    db: Database,
}

impl PgDeadJobRepository {
    pub fn new(db: impl Into<Database>) -> Self {
        Self { db: db.into() }
    }
}

macro_rules! dead_columns {
    () => {
        "id, kind, payload, attempts, enqueued_at, died_at, error, trace"
    };
}

#[derive(sqlx::FromRow)]
struct DeadRow {
    id: Uuid,
    kind: String,
    payload: String,
    attempts: i32,
    #[sqlx(try_from = "PgTimestamp")]
    enqueued_at: Timestamp,
    #[sqlx(try_from = "PgTimestamp")]
    died_at: Timestamp,
    error: String,
    trace: Option<String>,
}

impl DeadRow {
    fn into_dead(self) -> Result<DeadJob, AppError> {
        Ok(DeadJob::restore(
            JobId::from_uuid(self.id),
            self.kind,
            self.payload,
            count(self.attempts)?,
            self.enqueued_at,
            self.died_at,
            self.error,
            self.trace,
        ))
    }
}

#[async_trait]
impl DeadJobRepository for PgDeadJobRepository {
    async fn insert(&self, job: &DeadJob) -> Result<(), AppError> {
        sqlx::query(concat!(
            "INSERT INTO jobs.dead_jobs (",
            dead_columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             ON CONFLICT (id) DO UPDATE SET kind = EXCLUDED.kind, payload = EXCLUDED.payload, \
             attempts = EXCLUDED.attempts, enqueued_at = EXCLUDED.enqueued_at, \
             died_at = EXCLUDED.died_at, error = EXCLUDED.error, trace = EXCLUDED.trace"
        ))
        .bind(job.id().as_uuid())
        .bind(job.kind())
        .bind(job.payload())
        .bind(column(job.attempts())?)
        .bind(PgTimestamp::from(job.enqueued_at()))
        .bind(PgTimestamp::from(job.died_at()))
        .bind(job.error())
        .bind(job.trace())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn find(&self, id: JobId) -> Result<Option<DeadJob>, AppError> {
        // From the writer: retrying and deleting act on what this finds.
        sqlx::query_as::<_, DeadRow>(concat!(
            "SELECT ",
            dead_columns!(),
            " FROM jobs.dead_jobs WHERE id = $1"
        ))
        .bind(id.as_uuid())
        .fetch_optional(self.db.writer())
        .await
        .map_err(AppError::internal)?
        .map(DeadRow::into_dead)
        .transpose()
    }

    async fn list(&self, kind: Option<&str>, page: PageRequest) -> Result<Page<DeadJob>, AppError> {
        let mut query =
            QueryBuilder::new(concat!("SELECT ", dead_columns!(), " FROM jobs.dead_jobs"));
        if let Some(kind) = kind {
            query.push(" WHERE kind = ").push_bind(kind.to_owned());
        }
        push_page(&mut query, &page, ("died_at", "id"), kind.is_some())?;
        let jobs = query
            .build_query_as::<DeadRow>()
            .fetch_all(self.db.reader())
            .await
            .map_err(AppError::internal)?;
        page.try_page(jobs, DeadRow::into_dead, sort_key)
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
