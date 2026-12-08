use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};

use crate::{ClaimedJob, DeadJob, JobId, QueuedJob};

/// Where jobs wait until a worker runs them. Implemented in
/// `jobs-infrastructure`: Postgres, SQS and in memory. Every implementation
/// passes the same contract, `tests/contract.rs`, and promises only what
/// all of them keep.
///
/// A worker claims due jobs, which leases each to it for one try, then
/// completes the job or gives it back for another try. A job whose lease
/// runs out first, because its worker stopped, is due again. A job of a
/// kind that the worker does not know is passed over: given back untried.
///
/// Delivery is at least once. A job can run more than once: when it is
/// pushed twice, when its worker is too slow and finishes after another
/// worker has claimed it again, or, on SQS, when two claims take it at
/// once. A queue may ignore what that late worker
/// does with its claim, or apply it, but never loses the job: a late
/// `complete` follows a try that succeeded, and a late `retry` at most runs
/// the job once more.
#[async_trait]
pub trait JobQueue: Send + Sync {
    /// Adds `job`, to be claimed once its `run_at` has come, never before.
    /// Pushing a job again, under the same id, does not fail, but may run
    /// it twice. It queues the job again even while a claim holds it,
    /// whatever that claim does next: a queue that keeps one job per id puts
    /// the new one in its place, free of that claim, which can no longer
    /// complete it or give it back. Another claim may then take it while the
    /// first one's worker still runs it. An admin's retry of a dead job
    /// relies on this: a worker keeps the dead job before it takes the job
    /// out of the queue.
    async fn push(&self, job: &QueuedJob) -> Result<(), AppError>;

    /// Takes up to `limit` jobs that are due at `now`, and leases each until
    /// `lease_until`, when it is due again unless its try has ended. Each
    /// claim counts as a try, so a job claimed again because its worker
    /// stopped counts that try too.
    ///
    /// A lease keeps other claims away as a rule, not a promise. Postgres
    /// and memory never hand a leased job to another claim, but a standard
    /// SQS queue now and then hands one message out twice at once. Two
    /// workers may then run one job at the same time, and handlers must
    /// allow it.
    ///
    /// Jobs come roughly in the order they fell due, but no queue promises
    /// it. A claim can take fewer jobs than are due, or none at all, while
    /// another claim holds them; the worker claims again.
    async fn claim(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError>;

    /// Removes the job: it is done, or it is kept as a dead job. Returns
    /// `false`, and changes nothing, when the queue knows that the lease
    /// has run out and another claim holds the job. A queue that cannot
    /// tell, such as SQS, removes it if it can and returns `true`.
    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError>;

    /// Saves a death before completing its claim. Returns false without
    /// writing if the queue knows the claim has been displaced. Queues that
    /// can fence the write must keep the claim check and the save together.
    async fn keep_dead(
        &self,
        _claim: &ClaimedJob,
        record: &DeadJob,
        dead: &dyn DeadJobRepository,
    ) -> Result<bool, AppError> {
        dead.insert(record).await?;
        Ok(true)
    }

    /// Gives the job back, due again at `run_at`, with the `error` of the
    /// try that failed and the tries made so far. A worker that knows its
    /// kind has tried it, so it forgets when it was passed over.
    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        error: &str,
    ) -> Result<(), AppError>;

    /// Gives the job back untried, due again at `run_at`: a worker that does
    /// not know its kind, such as an older release's during a rollout,
    /// leaves it for one that does. The claim does not count as a try, the
    /// job keeps the error of its last try, and it records `since`, when a
    /// worker first passed it over, which the next claim reads back. As
    /// with `retry`, a worker whose lease has run out changes nothing, or at
    /// most has the job run once more.
    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: DateTime<Utc>,
        since: DateTime<Utc>,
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

    /// Forgets a dead job, because an admin deleted it, and saves `change`,
    /// the record of that, in the same transaction (ADR 0049). Fails with
    /// [`JobsError::NotFound`](crate::JobsError::NotFound) if there is
    /// none, and saves no record.
    async fn delete(&self, id: JobId, change: &Change) -> Result<(), AppError>;

    /// Forgets `job` if it is still the dead job kept under its id, as
    /// when it died: one kept since, because the job died again, stays.
    /// Returns whether it forgot it. A worker forgets a death it lost to
    /// another claim this way, and records nothing.
    async fn forget(&self, job: &DeadJob) -> Result<bool, AppError>;

    /// Forgets `job` as [`forget`](Self::forget) does, because an admin
    /// retried it, and saves `change`, the record of the retry, in the same
    /// transaction (ADR 0049). The record is saved even if the job died
    /// again since: it was queued again either way. Returns whether it
    /// forgot it.
    async fn forget_retried(&self, job: &DeadJob, change: &Change) -> Result<bool, AppError>;

    /// Forgets up to `limit` dead jobs that died before `before`, those
    /// that died first first, and returns how many it forgot. It passes
    /// over the kinds named in `kept`, however old their jobs: they wait
    /// for an admin, and take no place in a batch. Callers that run at
    /// once forget different jobs, and none waits for one another holds.
    async fn delete_died_before(
        &self,
        before: DateTime<Utc>,
        kept: &[&str],
        limit: u32,
    ) -> Result<u64, AppError>;
}

/// The records of the dead jobs that admins retried or deleted (ADR 0049).
/// Read only: nothing changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;
}
