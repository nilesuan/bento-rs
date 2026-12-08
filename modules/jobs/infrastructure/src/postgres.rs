use async_trait::async_trait;
use chrono::{DateTime, SubsecRound, Utc};
use jobs_domain::{
    ChangeLog, ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, JobsError, Lease, QueuedJob,
};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TimeAndId};
use platform::database::{Database, list_changes, push_page, record_change};
use sqlx::QueryBuilder;
use uuid::Uuid;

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
}

macro_rules! job_columns {
    () => {
        "id, kind, payload, run_at, attempts, enqueued_at, last_error, trace, passed_over_at"
    };
}

#[derive(sqlx::FromRow)]
struct JobRow {
    id: Uuid,
    kind: String,
    payload: String,
    run_at: DateTime<Utc>,
    attempts: i32,
    enqueued_at: DateTime<Utc>,
    last_error: Option<String>,
    trace: Option<String>,
    passed_over_at: Option<DateTime<Utc>>,
}

impl JobRow {
    fn into_job(self) -> Result<QueuedJob, AppError> {
        Ok(QueuedJob::restore(
            JobId::from_uuid(self.id),
            self.kind,
            self.payload,
            self.run_at,
            count(self.attempts)?,
            self.enqueued_at,
            self.last_error,
            self.trace,
            self.passed_over_at,
        ))
    }
}

#[async_trait]
impl JobQueue for PgJobQueue {
    async fn push(&self, job: &QueuedJob) -> Result<(), AppError> {
        // A job still here under the same id, even one a claim holds, gives
        // way to this one: clearing its lease leaves that claim nothing to
        // complete or give back. An admin may retry a dead job before the
        // worker that killed it has taken it out of the queue.
        sqlx::query(concat!(
            "INSERT INTO jobs.jobs (",
            job_columns!(),
            ") VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
             ON CONFLICT (id) DO UPDATE SET kind = EXCLUDED.kind, \
             payload = EXCLUDED.payload, run_at = EXCLUDED.run_at, \
             attempts = EXCLUDED.attempts, enqueued_at = EXCLUDED.enqueued_at, \
             last_error = EXCLUDED.last_error, trace = EXCLUDED.trace, \
             passed_over_at = EXCLUDED.passed_over_at, lease = NULL"
        ))
        .bind(job.id().as_uuid())
        .bind(job.kind())
        .bind(job.payload())
        .bind(job.run_at())
        .bind(column(job.attempts())?)
        .bind(job.enqueued_at())
        .bind(job.last_error())
        .bind(job.trace())
        .bind(job.passed_over_at())
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn claim(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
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
        .bind(now)
        .bind(lease_until)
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
        let removed = sqlx::query("DELETE FROM jobs.jobs WHERE id = $1 AND lease = $2")
            .bind(job.job().id().as_uuid())
            .bind(lease(job)?)
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(removed.rows_affected() == 1)
    }

    async fn keep_dead(
        &self,
        claim: &ClaimedJob,
        record: &DeadJob,
        _dead: &dyn DeadJobRepository,
    ) -> Result<bool, AppError> {
        // The Postgres queue and dead store share the jobs database. Lock
        // the matching queue row until the dead record has been written.
        insert_death(&self.db, record, Some(lease(claim)?)).await
    }

    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        error: &str,
    ) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE jobs.jobs \
             SET run_at = $3, last_error = $4, passed_over_at = NULL, lease = NULL \
             WHERE id = $1 AND lease = $2",
        )
        .bind(job.job().id().as_uuid())
        .bind(lease(job)?)
        .bind(run_at)
        .bind(error)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        since: DateTime<Utc>,
    ) -> Result<(), AppError> {
        // The claim counted a try, which this takes back.
        sqlx::query(
            "UPDATE jobs.jobs \
             SET run_at = $3, attempts = attempts - 1, passed_over_at = $4, lease = NULL \
             WHERE id = $1 AND lease = $2",
        )
        .bind(job.job().id().as_uuid())
        .bind(lease(job)?)
        .bind(run_at)
        .bind(since)
        .execute(self.db.writer())
        .await
        .map_err(AppError::internal)?;
        Ok(())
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
        "id, kind, payload, attempts, enqueued_at, died_at, error, trace, death_id"
    };
}

#[derive(sqlx::FromRow)]
struct DeadRow {
    id: Uuid,
    kind: String,
    payload: String,
    attempts: i32,
    enqueued_at: DateTime<Utc>,
    died_at: DateTime<Utc>,
    death_id: Option<Uuid>,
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
        )
        .with_death_id(self.death_id))
    }
}

async fn insert_death(db: &Database, job: &DeadJob, claim: Option<Uuid>) -> Result<bool, AppError> {
    let saved = sqlx::query(concat!(
        "INSERT INTO jobs.dead_jobs (",
        dead_columns!(),
        ") SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9
         WHERE $10::uuid IS NULL OR EXISTS (
             SELECT 1 FROM jobs.jobs WHERE id = $1 AND lease = $10 FOR UPDATE
         )
         ON CONFLICT (id) DO UPDATE SET kind = EXCLUDED.kind, payload = EXCLUDED.payload,
         attempts = EXCLUDED.attempts, enqueued_at = EXCLUDED.enqueued_at,
         died_at = EXCLUDED.died_at, error = EXCLUDED.error, trace = EXCLUDED.trace,
         death_id = EXCLUDED.death_id"
    ))
    .bind(job.id().as_uuid())
    .bind(job.kind())
    .bind(job.payload())
    .bind(column(job.attempts())?)
    .bind(job.enqueued_at())
    .bind(job.died_at())
    .bind(job.error())
    .bind(job.trace())
    .bind(job.death_id())
    .bind(claim)
    .execute(db.writer())
    .await
    .map_err(AppError::internal)?;
    Ok(saved.rows_affected() == 1)
}

#[async_trait]
impl DeadJobRepository for PgDeadJobRepository {
    async fn insert(&self, job: &DeadJob) -> Result<(), AppError> {
        insert_death(&self.db, job, None).await?;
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
        let deleted = sqlx::query("DELETE FROM jobs.dead_jobs WHERE id = $1 AND died_at = $2 AND death_id IS NOT DISTINCT FROM $3")
            .bind(job.id().as_uuid())
            .bind(job.died_at())
            .bind(job.death_id())
            .execute(self.db.writer())
            .await
            .map_err(AppError::internal)?;
        Ok(deleted.rows_affected() == 1)
    }

    async fn forget_retried(&self, job: &DeadJob, change: &Change) -> Result<bool, AppError> {
        let mut tx = self.db.writer().begin().await.map_err(AppError::internal)?;
        let deleted = sqlx::query("DELETE FROM jobs.dead_jobs WHERE id = $1 AND died_at = $2 AND death_id IS NOT DISTINCT FROM $3")
            .bind(job.id().as_uuid())
            .bind(job.died_at())
            .bind(job.death_id())
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
        record_change(&mut tx, CHANGES, change).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(deleted.rows_affected() == 1)
    }

    async fn delete_died_before(
        &self,
        before: DateTime<Utc>,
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
        .bind(before)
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
