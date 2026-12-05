use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::{AppError, Page, PageRequest};

use crate::{ClaimedJob, DeadJob, JobId, QueuedJob};

/// Where jobs wait until a worker runs them. Implemented in
/// `jobs-infrastructure` (Postgres and in-memory); every implementation
/// must behave the same.
///
/// A worker claims due jobs, which leases each to it for one try, then
/// completes the job or gives it back for another try. A job whose lease
/// runs out first, because its worker stopped, is due again.
#[async_trait]
pub trait JobQueue: Send + Sync {
    /// Adds `job`, to be claimed from its `run_at`. A job queued already
    /// under the same id stays as it is.
    async fn push(&self, job: &QueuedJob) -> Result<(), AppError>;

    /// Takes up to `limit` jobs that are due at `now`, those due the
    /// longest first, and leases each until `lease_until`: until then, no
    /// other claim returns it. Each claim counts as a try.
    async fn claim(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError>;

    /// Removes the job: it is done, or it is kept as a dead job. Does
    /// nothing if its lease has run out and another claim holds it, and
    /// returns whether it removed the job.
    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError>;

    /// Gives the job back, due again at `run_at`, with the `error` of the
    /// try that failed. Does nothing if its lease has run out and another
    /// claim holds it.
    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        error: &str,
    ) -> Result<(), AppError>;
}

/// Where dead jobs are kept until an admin retries or deletes them.
/// Implemented in `jobs-infrastructure` (Postgres and in-memory), whatever
/// queue the jobs ran from.
#[async_trait]
pub trait DeadJobRepository: Send + Sync {
    /// Keeps `job`, in place of a dead job with the same id: one that died
    /// again after an admin retried it.
    async fn insert(&self, job: &DeadJob) -> Result<(), AppError>;

    async fn find(&self, id: JobId) -> Result<Option<DeadJob>, AppError>;

    /// A page of dead jobs, newest first: by when they died, then by id
    /// ([`TimeAndId`](kernel::TimeAndId)). Only those of `kind`, if given.
    async fn list(&self, kind: Option<&str>, page: PageRequest) -> Result<Page<DeadJob>, AppError>;

    /// Forgets a dead job. Fails with
    /// [`JobsError::NotFound`](crate::JobsError::NotFound) if there is none.
    async fn delete(&self, id: JobId) -> Result<(), AppError>;

    /// Forgets `job` if it is still the dead job kept under its id, as
    /// when it died: one kept since, because the job died again, stays.
    /// Returns whether it forgot it.
    async fn forget(&self, job: &DeadJob) -> Result<bool, AppError>;
}
