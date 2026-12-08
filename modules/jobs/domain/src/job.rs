use std::fmt;

use chrono::{DateTime, TimeDelta, Utc};
use kernel::{Job, JobKind};
use uuid::Uuid;

/// A job's id: the same on every try, and after an admin retries the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct JobId(Uuid);

impl JobId {
    /// A new, time-ordered (UUIDv7) id.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for JobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A job in the queue: waiting for its time, for a worker, or for its
/// current try to end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedJob {
    id: JobId,
    kind: String,
    payload: String,
    run_at: DateTime<Utc>,
    attempts: u32,
    enqueued_at: DateTime<Utc>,
    last_error: Option<String>,
    trace: Option<String>,
    passed_over_at: Option<DateTime<Utc>>,
}

impl QueuedJob {
    /// A job of `kind`, queued at `now`, to run from `run_at` (or at once,
    /// if that has passed). `trace` is the trace that queued it, in the
    /// form `server` writes it, which each try links to.
    pub fn new(
        id: JobId,
        kind: impl Into<String>,
        payload: impl Into<String>,
        run_at: DateTime<Utc>,
        now: DateTime<Utc>,
        trace: Option<String>,
    ) -> Self {
        Self {
            id,
            kind: kind.into(),
            payload: payload.into(),
            run_at: run_at.max(now),
            attempts: 0,
            enqueued_at: now,
            last_error: None,
            trace,
            passed_over_at: None,
        }
    }

    /// `dead`, queued again at `now` by an admin: the same job, with all
    /// its tries ahead of it once more.
    pub fn retry_dead(dead: &DeadJob, now: DateTime<Utc>) -> Self {
        Self {
            id: dead.id,
            kind: dead.kind.clone(),
            payload: dead.payload.clone(),
            run_at: now,
            attempts: 0,
            enqueued_at: dead.enqueued_at,
            last_error: None,
            trace: dead.trace.clone(),
            passed_over_at: None,
        }
    }

    #[allow(clippy::too_many_arguments)] // one argument per stored column
    pub fn restore(
        id: JobId,
        kind: String,
        payload: String,
        run_at: DateTime<Utc>,
        attempts: u32,
        enqueued_at: DateTime<Utc>,
        last_error: Option<String>,
        trace: Option<String>,
        passed_over_at: Option<DateTime<Utc>>,
    ) -> Self {
        Self {
            id,
            kind,
            payload,
            run_at,
            attempts,
            enqueued_at,
            last_error,
            trace,
            passed_over_at,
        }
    }

    pub fn id(&self) -> JobId {
        self.id
    }

    /// The name of its kind, such as `files:DeleteContent`.
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// What the job needs to know, as JSON.
    pub fn payload(&self) -> &str {
        &self.payload
    }

    /// When it is due: when it may next be claimed.
    pub fn run_at(&self) -> DateTime<Utc> {
        self.run_at
    }

    /// How many times it has been claimed, the current try included.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn enqueued_at(&self) -> DateTime<Utc> {
        self.enqueued_at
    }

    /// Why its last try failed, if one did.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// The trace that queued it.
    pub fn trace(&self) -> Option<&str> {
        self.trace.as_deref()
    }

    /// When a worker that does not know its kind first passed it over,
    /// leaving it for one that does, if one has since its last try ended
    /// ([`JobQueue::pass_over`](crate::JobQueue::pass_over)).
    pub fn passed_over_at(&self) -> Option<DateTime<Utc>> {
        self.passed_over_at
    }
}

/// A job that a worker has claimed for one try, with the lease that says
/// so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimedJob {
    job: QueuedJob,
    lease: Lease,
}

impl ClaimedJob {
    pub fn new(job: QueuedJob, lease: Lease) -> Self {
        Self { job, lease }
    }

    pub fn job(&self) -> &QueuedJob {
        &self.job
    }

    pub fn lease(&self) -> &Lease {
        &self.lease
    }

    /// This try, as the handler of `kind` gets it.
    pub fn to_job(&self, kind: JobKind) -> Job {
        Job::new(
            self.job.id.as_uuid(),
            kind,
            self.job.payload.clone(),
            self.job.attempts,
            self.job.enqueued_at,
        )
    }
}

/// What makes a claim a claim, which the queue is given back when the try
/// ends: a token that Postgres checks, so that a worker whose lease ran out
/// cannot finish a job that another worker has claimed since, or the
/// receipt of an SQS message. What it holds is the adapter's business.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease(String);

impl Lease {
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A job that cannot succeed, or that has used up its tries, kept for an
/// admin to retry or delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeadJob {
    id: JobId,
    death_id: Option<Uuid>,
    kind: String,
    payload: String,
    attempts: u32,
    enqueued_at: DateTime<Utc>,
    died_at: DateTime<Utc>,
    error: String,
    trace: Option<String>,
}

impl DeadJob {
    /// `job`, dead at `now` after `tries` tries, because of `error`.
    pub fn new(job: &QueuedJob, tries: u32, error: &str, now: DateTime<Utc>) -> Self {
        Self {
            id: job.id,
            death_id: Some(Uuid::now_v7()),
            kind: job.kind.clone(),
            payload: job.payload.clone(),
            attempts: tries,
            enqueued_at: job.enqueued_at,
            died_at: now,
            error: clip_error(error),
            trace: job.trace.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)] // one argument per stored column
    pub fn restore(
        id: JobId,
        kind: String,
        payload: String,
        attempts: u32,
        enqueued_at: DateTime<Utc>,
        died_at: DateTime<Utc>,
        error: String,
        trace: Option<String>,
    ) -> Self {
        Self {
            id,
            death_id: None,
            kind,
            payload,
            attempts,
            enqueued_at,
            died_at,
            error,
            trace,
        }
    }

    pub fn id(&self) -> JobId {
        self.id
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn payload(&self) -> &str {
        &self.payload
    }

    /// The identity of this death, independent of the clock. Legacy rows
    /// have no death id.
    pub fn death_id(&self) -> Option<Uuid> {
        self.death_id
    }

    pub fn with_death_id(mut self, death_id: Option<Uuid>) -> Self {
        self.death_id = death_id;
        self
    }

    /// How many times it was tried.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn enqueued_at(&self) -> DateTime<Utc> {
        self.enqueued_at
    }

    pub fn died_at(&self) -> DateTime<Utc> {
        self.died_at
    }

    /// Why its last try failed.
    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn trace(&self) -> Option<&str> {
        self.trace.as_deref()
    }
}

/// The longest error kept with a job, in characters: enough for a chain of
/// causes, too little for a dump.
pub const MAX_ERROR_CHARS: usize = 2_000;

/// The largest payload a job may carry, in bytes, the same whatever the
/// queue: every queue takes it with room to spare (SQS takes messages of up
/// to 1 MiB, and bills each 64 KiB as a request). A payload holds ids and
/// values, never whole records.
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;

/// `error`, cut to [`MAX_ERROR_CHARS`].
pub fn clip_error(error: &str) -> String {
    match error.char_indices().nth(MAX_ERROR_CHARS) {
        Some((end, _)) => format!("{}…", &error[..end]),
        None => error.to_owned(),
    }
}

/// How long a job waits to be tried again after its `attempts`-th try
/// failed: 15 seconds after the first, twice as long after each try that
/// follows, and an hour at most.
///
/// Each wait is shortened by up to half, by an amount that the job's id
/// decides. Jobs that failed together, in an outage, are then not all tried
/// again at the same moment, and each job's waits stay the same from one
/// run to the next.
pub fn retry_delay(id: JobId, attempts: u32) -> TimeDelta {
    const FIRST_MS: i64 = 15_000;
    const LONGEST_MS: i64 = 60 * 60 * 1_000;
    let doublings = attempts.saturating_sub(1).min(20);
    let full = (FIRST_MS << doublings).min(LONGEST_MS);
    // Up to 1023/1024 of half the wait.
    let cut = full / 2 * spread(id, attempts) / 1_024;
    TimeDelta::milliseconds(full - cut)
}

/// How long workers that do not know a job's kind leave it for one that
/// does, from the first time one of them passed it over: a day. Long enough
/// to outlast a rollout, and a rollback until the newer release runs again.
/// After that, the next worker to meet it keeps it as a dead job, where an
/// admin sees it and can retry it once a worker that knows the kind runs.
/// A try by a worker that knows the kind starts the count again only once
/// it ends and gives the job back ([`JobQueue::retry`](crate::JobQueue::retry)):
/// one that never ends, as when its worker stops, does not.
pub const UNKNOWN_KIND_PATIENCE: TimeDelta = TimeDelta::hours(24);

/// How long a job waits after a worker that does not know its kind passes
/// it over, `passed_over_for` after the first time one did: as long again,
/// from 15 seconds to 5 minutes. A worker that knows the kind, during a
/// rollout, finds it again soon; one that waits for a newer release, after
/// a rollback, costs a claim every 5 minutes.
pub fn pass_over_delay(passed_over_for: TimeDelta) -> TimeDelta {
    passed_over_for.clamp(TimeDelta::seconds(15), TimeDelta::minutes(5))
}

/// A number from 0 to 1023, the same for the same id and try, and spread
/// evenly across ids: the FNV-1a hash of both.
fn spread(id: JobId, attempts: u32) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.0.as_bytes().iter().chain(&attempts.to_be_bytes()) {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    i64::from(u16::try_from(hash % 1_024).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
    }

    #[test]
    fn a_job_due_in_the_past_is_due_now() {
        let job = QueuedJob::new(
            JobId::generate(),
            "files:DeleteContent",
            "{}",
            at(-60),
            at(0),
            None,
        );

        assert_eq!(job.run_at(), at(0));
        assert_eq!((job.attempts(), job.last_error()), (0, None));
        assert_eq!(job.passed_over_at(), None);
    }

    #[test]
    fn a_job_passed_over_waits_as_long_again_from_fifteen_seconds_to_five_minutes() {
        let wait = |seconds| pass_over_delay(TimeDelta::seconds(seconds)).num_seconds();

        assert_eq!([wait(0), wait(15), wait(40), wait(300)], [15, 15, 40, 300]);
        assert_eq!(wait(86_400), 300);
        assert!(UNKNOWN_KIND_PATIENCE >= TimeDelta::hours(1));
    }

    #[test]
    fn waits_double_from_fifteen_seconds_to_an_hour() {
        let id = JobId::generate();
        let ranges: Vec<(i64, i64)> = (1..=10)
            .map(|attempts| {
                let full = (15_i64 << (attempts - 1)).min(3_600);
                (full / 2, full)
            })
            .collect();

        for (attempts, (shortest, longest)) in (1..=10).zip(ranges) {
            let wait = retry_delay(id, attempts).num_milliseconds();
            assert!(
                (shortest * 1_000..=longest * 1_000).contains(&wait),
                "try {attempts}: {wait} ms is not from {shortest} to {longest} s"
            );
        }
        for attempts in [11, 50, u32::MAX] {
            let wait = retry_delay(id, attempts);
            assert!(
                (TimeDelta::minutes(30)..=TimeDelta::hours(1)).contains(&wait),
                "try {attempts}: {wait}"
            );
        }
    }

    #[test]
    fn jobs_that_failed_together_wait_different_times() {
        let waits: std::collections::HashSet<i64> = (0..100)
            .map(|_| retry_delay(JobId::generate(), 3).num_milliseconds())
            .collect();
        let id = JobId::generate();

        assert!(waits.len() > 50, "only {} different waits", waits.len());
        assert_eq!(retry_delay(id, 3), retry_delay(id, 3), "the same each time");
    }

    #[test]
    fn a_dead_job_keeps_what_it_was_and_why_it_died() {
        let mut job = QueuedJob::new(
            JobId::generate(),
            "files:DeleteContent",
            "{}",
            at(0),
            at(0),
            Some("trace".to_owned()),
        );
        job.attempts = 3;
        job.passed_over_at = Some(at(30));

        let dead = DeadJob::new(&job, 3, &"x".repeat(MAX_ERROR_CHARS + 10), at(90));
        let again = QueuedJob::retry_dead(&dead, at(120));

        assert_eq!(
            (dead.id(), dead.attempts(), dead.died_at()),
            (job.id(), 3, at(90))
        );
        assert_eq!(
            dead.error().chars().count(),
            MAX_ERROR_CHARS + 1,
            "cut, with an ellipsis"
        );
        assert_eq!(
            (again.id(), again.attempts(), again.run_at()),
            (job.id(), 0, at(120))
        );
        assert_eq!((again.enqueued_at(), again.trace()), (at(0), Some("trace")));
        assert_eq!(
            again.passed_over_at(),
            None,
            "all its waits ahead of it too"
        );
    }
}
