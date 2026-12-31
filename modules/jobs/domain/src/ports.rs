use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, NewJob, Page, PageRequest, TimeDelta, Timestamp};

use crate::{ClaimedJob, DeadJob, JobId, QueuedJob, UniqueKey, WebhookDelivery};

/// Where jobs wait until a worker runs them. Implemented in
/// `jobs-infrastructure`: Postgres, SQS and in memory. Every implementation
/// passes the same contract, `tests/contract.rs`, and promises only what
/// all of them keep.
///
/// A worker claims due jobs, which leases each to it for one try, then
/// completes the job or gives it back for another try. A job whose lease
/// runs out first, because its worker stopped, is due again. A job of a
/// kind that the worker does not know is passed over, and so is one whose
/// handler cannot run it yet: given back untried.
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
    /// Adds `job`, to be claimed once its `run_at` has come, never before,
    /// and returns whether it did. Pushing a job again, under the same id,
    /// does not fail, but may run it twice: a broker adds a message each
    /// time. A queue that keeps one job per id, as Postgres and memory do,
    /// adds nothing while it holds one with that id, and returns `false`:
    /// the job it holds leaves as it would have, when a claim that holds it
    /// completes it. An admin's retry of a dead job relies on the answer,
    /// since a worker keeps a dead job before it takes the job out.
    async fn push(&self, job: &QueuedJob) -> Result<bool, AppError>;

    /// Takes up to `limit` jobs that are due at `now`, and leases each until
    /// `lease_until`, when it is due again unless its try has ended. Each
    /// claim counts as a try, so a job claimed again because its worker
    /// stopped counts that try too. Each job comes with all that it was
    /// pushed with, its [unique key](QueuedJob::unique_key) included, which
    /// is released only by the claim that ends the job.
    ///
    /// A lease keeps other claims away as a rule, not a promise. Postgres
    /// and memory never hand a leased job to another claim, but a standard
    /// SQS queue now and then hands one message out twice at once. Two
    /// workers may then run one job at the same time, and handlers must
    /// allow it.
    ///
    /// Jobs come roughly in the order they fell due, but no queue promises
    /// it. A claim can take fewer jobs than are due, or none at all, while
    /// another claim holds them, or where many that do not open are due
    /// before them; the worker claims again.
    async fn claim(
        &self,
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError>;

    /// Removes the job: it is done, or it is kept as a dead job. Returns
    /// `false`, and changes nothing, when the queue knows that the lease
    /// has run out and another claim holds the job. A queue that cannot
    /// tell, such as SQS, removes it if it can and returns `true`.
    ///
    /// The caller releases the job's [unique key](UniqueKeys::release) next.
    /// Postgres, which keeps both, frees the key with the job when no lock
    /// keeps it from that, so that nothing comes between the two.
    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError>;

    /// Gives the job back, due again at `run_at`, with the `error` of the
    /// try that failed and the tries made so far. A worker that knows its
    /// kind has tried it, so it forgets when it was passed over.
    async fn retry(&self, job: &ClaimedJob, run_at: Timestamp, error: &str)
    -> Result<(), AppError>;

    /// Gives the job back untried, due again at `run_at`: the claim does not
    /// count as a try, and the job keeps the error of its last try. A worker
    /// that cannot run it in its process leaves it so for one that can, and
    /// says in `since` when one first passed it over, which the next claim
    /// reads back: one that does not know its kind, such as an older
    /// release's during a rollout, or one with the module off whose feature
    /// the job waits for. One whose handler cannot run it yet puts it off so,
    /// without a `since`: the job then forgets, as after a `retry`, when it
    /// was passed over. As with `retry`, a worker whose lease has run out
    /// changes nothing, or at most has the job run once more.
    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        since: Option<Timestamp>,
    ) -> Result<(), AppError>;

    /// What waits in the queue at `now`, for those who watch it. It changes
    /// nothing, and is asked for often: each queue answers with what it can
    /// say at once, and a caller may stop waiting for the answer.
    ///
    /// - Postgres stops counting at 100,000 jobs.
    /// - SQS counts approximately, and may be a minute or more behind. A job
    ///   due in more than 15 minutes counts as due now and then, until a
    ///   claim sends it on.
    /// - RabbitMQ also counts none when it cannot reach the queue's leader,
    ///   as while most of a cluster's nodes are down: a claim fails then.
    /// - Neither SQS nor RabbitMQ says for how long a job has waited.
    async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError>;
}

/// What waits in a [`JobQueue`] at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backlog {
    /// How many jobs are due, and wait for a claim. A job whose lease ran
    /// out is due again, and counts.
    pub due: u64,
    /// For how long the job that is due the longest has waited, since it
    /// fell due: zero when none is due, and `None` from a queue that cannot
    /// say.
    pub longest_wait: Option<TimeDelta>,
}

/// Where the keys of unique jobs are kept, whatever queue the jobs wait in:
/// a key of a kind is held by one job at a time, until it is released or
/// expires. Implemented in `jobs-infrastructure` (Postgres and in-memory).
/// Keys are kept as hashes or as codes of them ([`UniqueKey`]): one that was
/// taken in either form is held in both.
///
/// The deliveries of webhooks are remembered here too, each by a key that its
/// job goes on holding once it is done ([`WebhookDelivery::kind`]).
#[async_trait]
pub trait UniqueKeys: Send + Sync {
    /// Takes `key` of `kind` for `job`, which is about to be queued, to
    /// expire at `until`, unless another job holds it at `now`: one whose
    /// key expires after `now`. An expired key is free. Calls made at once,
    /// from any number of instances, give the key to one job.
    ///
    /// Returns the job that holds the key once this is done: `job` if it
    /// took it, or another that is queued. While another is still being
    /// queued, which may fail, this waits to see, until that job is queued
    /// ([`refresh`](Self::refresh)) or frees the key. After a few seconds of
    /// that it fails, rather than name a job that may never run.
    ///
    /// If this fails, `job` may have taken the key all the same, with only
    /// the answer lost. The key is then freed soon after, as a rule, and
    /// expires at `until` at the latest.
    async fn take(
        &self,
        kind: &str,
        key: UniqueKey,
        job: JobId,
        now: Timestamp,
        until: Timestamp,
    ) -> Result<JobId, AppError>;

    /// Keeps each of `held`, a kind, its key and a job that is queued: the
    /// key expires no earlier than `until`, if that job holds it, as it does
    /// after the key expired while no other job took it. Changes nothing for
    /// the others. One call for them all: a worker keeps the keys of every
    /// job it claimed before it runs any, while their leases run.
    ///
    /// Fails after a few seconds without an answer, and then goes on trying
    /// in the background for a few minutes.
    async fn refresh(
        &self,
        held: &[(&str, UniqueKey, JobId)],
        until: Timestamp,
    ) -> Result<(), AppError>;

    /// Frees each of `held`, a kind, its key and a job, if that job holds
    /// the key. Changes nothing for the others. One call for them all, as in
    /// [`refresh`](Self::refresh).
    ///
    /// Fails, and goes on trying, as `refresh` does: the jobs have ended, or
    /// were never queued, so nothing else frees their keys before these
    /// expire.
    async fn release(&self, held: &[(&str, UniqueKey, JobId)]) -> Result<(), AppError>;

    /// Forgets up to `limit` keys that expired before `before`, and returns
    /// how many it forgot. The job of one that is forgotten can no longer
    /// keep it. Callers that run at once forget different keys, and none
    /// waits for one that another holds.
    async fn delete_expired_before(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>;
}

/// Queues the job of each delivery of a webhook once. The server implements
/// it with this module's own use case, as it does `kernel::Jobs`: with the
/// trace of the request, and in a task that no sender who goes away stops.
#[async_trait]
pub trait Deliveries: Send + Sync {
    /// Queues `job` for `delivery`, unless its job was queued before, and
    /// returns whether it did. While another instance queues it, this waits
    /// to see, as [`UniqueKeys::take`] does.
    ///
    /// If this fails, the delivery counts as not taken, and its sender may
    /// send it again. Where only the queue's answer was lost, its job then
    /// runs twice.
    async fn queue_once(&self, delivery: WebhookDelivery, job: NewJob) -> Result<bool, AppError>;
}

/// Counts what became of the requests that came for each webhook, for those
/// who watch them.
pub trait WebhookCounts: Send + Sync {
    /// Counts one that came for `webhook`, a declared one, and never a name
    /// that a caller made up.
    fn count(&self, webhook: &'static str, outcome: &'static str);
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

    /// Whether a dead job with that id is kept, whatever became of what it
    /// carried: one that no longer opens is there too.
    async fn is_dead(&self, id: JobId) -> Result<bool, AppError>;

    /// A page of dead jobs, newest first: by when they died, then by id
    /// ([`TimeAndId`](kernel::TimeAndId)). Only those of `kind`, if given.
    async fn list(&self, kind: Option<&str>, page: PageRequest) -> Result<Page<DeadJob>, AppError>;

    /// How many dead jobs are kept, of every kind, for those who watch them.
    /// May lag a moment behind the writes. It is asked for often: Postgres
    /// stops counting at 100,000, and a caller may stop waiting for the
    /// answer.
    async fn count(&self) -> Result<u64, AppError>;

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
        before: Timestamp,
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
