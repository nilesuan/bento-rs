use std::{fmt, time::Duration};

use kernel::{Job, JobKind, TenantId, TimeDelta, Timestamp};
use sha2::{Digest, Sha256};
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

/// What a job is unique by, among the jobs of its kind: the key its module
/// gave it (`kernel::NewJob::unique_by`), in the forms that it is kept in and
/// carried with the job, one or both of them. The key itself is in neither,
/// so that one built from an email or another personal value leaves none in a
/// table or a message.
///
/// - Its hash, SHA-256. Whoever guesses the key can check the guess by it.
/// - A code of that hash, which only the jobs module's own key makes, so that
///   nobody else can (ADR 0184). It takes the hash's place where the module
///   encrypts what it keeps.
///
/// Two that hold one key in different forms are not equal, though
/// [`UniqueKeys`](crate::UniqueKeys) knows them for the same.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct UniqueKey {
    hash: Option<[u8; 32]>,
    code: Option<[u8; 32]>,
}

impl UniqueKey {
    /// `key`, by its hash.
    pub fn of(key: &str) -> Self {
        Self {
            hash: Some(Sha256::digest(key.as_bytes()).into()),
            code: None,
        }
    }

    /// `key` in `tenant`, by its hash: never the same as that of another
    /// tenant's, or of the deployment's own.
    pub fn in_tenant(tenant: TenantId, key: &str) -> Self {
        let hash = Sha256::new()
            // No text has this byte, so no key by itself has this hash.
            .chain_update([0xff])
            .chain_update(tenant.as_uuid())
            .chain_update(key);
        Self {
            hash: Some(hash.finalize().into()),
            code: None,
        }
    }

    /// Rebuilds a key from the forms that it was kept in. One that is not 32
    /// bytes long, which nothing here writes, is none; and there is no key
    /// where neither is one.
    pub fn from_kept(hash: Option<&[u8]>, code: Option<&[u8]>) -> Option<Self> {
        let whole = |form: Option<&[u8]>| form.and_then(|form| form.try_into().ok());
        let key = Self {
            hash: whole(hash),
            code: whole(code),
        };
        (key.hash.is_some() || key.code.is_some()).then_some(key)
    }

    /// The same key with its code as well.
    #[must_use]
    pub fn with_code(self, code: [u8; 32]) -> Self {
        Self {
            code: Some(code),
            ..self
        }
    }

    /// The same key by its code alone, if it has one.
    #[must_use]
    pub fn by_its_code(self) -> Self {
        match self.code {
            Some(_) => Self { hash: None, ..self },
            None => self,
        }
    }

    pub fn hash(&self) -> Option<&[u8; 32]> {
        self.hash.as_ref()
    }

    pub fn code(&self) -> Option<&[u8; 32]> {
        self.code.as_ref()
    }
}

/// By hand: even a key's hash stays out of the logs, since a key built
/// from a guessable value, such as an email, can be found from it.
impl fmt::Debug for UniqueKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UniqueKey(<redacted>)")
    }
}

/// How long a job's unique key outlasts the time the job is next due:
/// when it was queued for, when the lease of a claim on it ends, or when a
/// try that failed gives it back for. Each of those pushes the key's expiry
/// later, never earlier, and a dispatch treats an expired key as free.
///
/// It bounds two things. A due job that waits longer than this for a
/// worker, in a backlog, loses its key, and a dispatch with that key then
/// queues another job. A key that nothing releases, because a broker lost
/// the job's message or an instance stopped before it released the key,
/// holds back the dispatches with that key for this long after its job was
/// last due or leased, and no longer.
pub const KEY_HOLD: TimeDelta = TimeDelta::hours(1);

/// How long a dispatch holds a job's unique key while it queues the job.
/// Once the job is queued, the key is kept until its [`key_expiry`].
///
/// A dispatch may stop in between, as when its instance does. No job then
/// releases the key, which holds back the dispatches with it for this long
/// and no longer, however far ahead the job was due. A dispatch that takes
/// longer than this lets another with the key queue a job too, so `framework`
/// gives up on one that does.
pub const QUEUING_HOLD: TimeDelta = TimeDelta::minutes(1);

/// When the unique key of a job next due at `due` expires: [`KEY_HOLD`]
/// later, or at the last moment there is for a job due close to it.
pub fn key_expiry(due: Timestamp) -> Timestamp {
    due.checked_add_signed(KEY_HOLD).unwrap_or(Timestamp::MAX)
}

/// A job in the queue: waiting for its time, for a worker, or for its
/// current try to end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedJob {
    id: JobId,
    kind: String,
    payload: String,
    run_at: Timestamp,
    attempts: u32,
    enqueued_at: Timestamp,
    last_error: Option<String>,
    trace: Option<String>,
    passed_over_at: Option<Timestamp>,
    unique_key: Option<UniqueKey>,
    tenant: Option<TenantId>,
}

impl QueuedJob {
    /// A job of `kind`, queued at `now`, to run from `run_at` (or at once,
    /// if that has passed). `trace` is the trace that queued it, in the
    /// form `framework` writes it, which each try links to.
    pub fn new(
        id: JobId,
        kind: impl Into<String>,
        payload: impl Into<String>,
        run_at: Timestamp,
        now: Timestamp,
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
            unique_key: None,
            tenant: None,
        }
    }

    /// `dead`, queued again at `now` by an admin: the same job, with all
    /// its tries ahead of it once more. Without its unique key, which was
    /// released when it died: the admin's retry is queued whatever job
    /// holds the key since.
    pub fn retry_dead(dead: &DeadJob, now: Timestamp) -> Self {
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
            unique_key: None,
            tenant: dead.tenant,
        }
    }

    /// The same job, unique by `key` among the jobs of its kind, or by
    /// nothing: what a queue stores with it, and gives back with each
    /// claim.
    #[must_use]
    pub fn with_unique_key(self, key: Option<UniqueKey>) -> Self {
        Self {
            unique_key: key,
            ..self
        }
    }

    /// The same job, which works for `tenant`, or for the deployment itself.
    #[must_use]
    pub fn in_tenant(self, tenant: Option<TenantId>) -> Self {
        Self { tenant, ..self }
    }

    #[allow(clippy::too_many_arguments)] // one argument per stored column
    pub fn restore(
        id: JobId,
        kind: String,
        payload: String,
        run_at: Timestamp,
        attempts: u32,
        enqueued_at: Timestamp,
        last_error: Option<String>,
        trace: Option<String>,
        passed_over_at: Option<Timestamp>,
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
            unique_key: None,
            tenant: None,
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
    pub fn run_at(&self) -> Timestamp {
        self.run_at
    }

    /// How many times it has been claimed, the current try included.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn enqueued_at(&self) -> Timestamp {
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

    /// When a worker that does not know its kind, or whose process cannot
    /// run it, first passed it over, leaving it for one that can, if one has
    /// since a worker that can last gave it back
    /// ([`JobQueue::pass_over`](crate::JobQueue::pass_over)).
    pub fn passed_over_at(&self) -> Option<Timestamp> {
        self.passed_over_at
    }

    /// What it is unique by among the jobs of its kind, if anything
    /// ([`UniqueKeys`](crate::UniqueKeys)).
    pub fn unique_key(&self) -> Option<UniqueKey> {
        self.unique_key
    }

    /// The tenant it works for, or `None` for the deployment itself.
    pub fn tenant(&self) -> Option<TenantId> {
        self.tenant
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

    /// Has the job carry `payload` from this try on: it goes back with that to
    /// be tried again ([`JobQueue::retry`](crate::JobQueue::retry)), and is kept
    /// with it if it dies.
    pub fn carry(&mut self, payload: impl Into<String>) {
        self.job.payload = payload.into();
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
        .in_tenant(self.job.tenant)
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
    kind: String,
    payload: String,
    attempts: u32,
    enqueued_at: Timestamp,
    died_at: Timestamp,
    error: String,
    trace: Option<String>,
    tenant: Option<TenantId>,
}

impl DeadJob {
    /// `job`, dead at `now` after `tries` tries, because of `error`.
    pub fn new(job: &QueuedJob, tries: u32, error: &str, now: Timestamp) -> Self {
        Self {
            id: job.id,
            kind: job.kind.clone(),
            payload: job.payload.clone(),
            attempts: tries,
            enqueued_at: job.enqueued_at,
            died_at: now,
            error: clip_error(error),
            trace: job.trace.clone(),
            tenant: job.tenant,
        }
    }

    #[allow(clippy::too_many_arguments)] // one argument per stored column
    pub fn restore(
        id: JobId,
        kind: String,
        payload: String,
        attempts: u32,
        enqueued_at: Timestamp,
        died_at: Timestamp,
        error: String,
        trace: Option<String>,
    ) -> Self {
        Self {
            id,
            kind,
            payload,
            attempts,
            enqueued_at,
            died_at,
            error,
            trace,
            tenant: None,
        }
    }

    /// The same job, which worked for `tenant`, or for the deployment itself.
    #[must_use]
    pub fn in_tenant(self, tenant: Option<TenantId>) -> Self {
        Self { tenant, ..self }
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

    /// How many times it was tried.
    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn enqueued_at(&self) -> Timestamp {
        self.enqueued_at
    }

    pub fn died_at(&self) -> Timestamp {
        self.died_at
    }

    /// Why its last try failed.
    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn trace(&self) -> Option<&str> {
        self.trace.as_deref()
    }

    /// The tenant it worked for, or `None` for the deployment itself.
    pub fn tenant(&self) -> Option<TenantId> {
        self.tenant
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

/// `error` as it is kept with a job: cut to [`MAX_ERROR_CHARS`], and with
/// U+FFFD in place of each NUL, which no text in Postgres can hold. An error
/// may repeat what another server said, which could be anything.
pub fn clip_error(error: &str) -> String {
    let mut chars = error.chars().map(|c| match c {
        '\0' => char::REPLACEMENT_CHARACTER,
        c => c,
    });
    let kept: String = chars.by_ref().take(MAX_ERROR_CHARS).collect();
    if chars.next().is_some() {
        format!("{kept}…")
    } else {
        kept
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
/// it ends and gives the job back, to be tried again
/// ([`JobQueue::retry`](crate::JobQueue::retry)) or because its handler puts
/// it off: one that never ends, as when its worker stops, does not.
///
/// A worker leaves for as long a job that waits for a feature of a module
/// that is off in its process, and may be on in another.
pub const UNKNOWN_KIND_PATIENCE: TimeDelta = TimeDelta::hours(24);

/// How long a job waits after a worker that does not know its kind passes
/// it over, `passed_over_for` after the first time one did: as long again,
/// from 15 seconds to 5 minutes. A worker that knows the kind, during a
/// rollout, finds it again soon; one that waits for a newer release, after
/// a rollback, costs a claim every 5 minutes.
pub fn pass_over_delay(passed_over_for: TimeDelta) -> TimeDelta {
    passed_over_for.clamp(TimeDelta::seconds(15), TimeDelta::minutes(5))
}

/// How long a job waits when its handler asks to run it `wait` from now
/// ([`AppError::retry_after`](kernel::AppError::retry_after)): as long as it
/// asks, but a second at least, so that a job put off again and again does
/// not keep a worker busy, and a day at most, after which its handler is
/// asked again.
pub fn put_off_delay(wait: Duration) -> TimeDelta {
    TimeDelta::from_std(wait)
        .unwrap_or(TimeDelta::MAX)
        .clamp(TimeDelta::seconds(1), TimeDelta::days(1))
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
    use kernel::ScheduledRun;

    use super::*;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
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
    fn a_job_put_off_waits_as_long_as_asked_from_a_second_to_a_day() {
        assert_eq!(put_off_delay(Duration::ZERO), TimeDelta::seconds(1));
        assert_eq!(
            put_off_delay(Duration::from_millis(1_500)),
            TimeDelta::milliseconds(1_500)
        );
        assert_eq!(
            put_off_delay(Duration::from_secs(60)),
            TimeDelta::minutes(1)
        );
        assert_eq!(put_off_delay(Duration::MAX), TimeDelta::days(1));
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
        job.tenant = Some(TenantId::generate());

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
        assert!(dead.tenant() == job.tenant() && again.tenant() == job.tenant());
        assert_eq!(
            again.passed_over_at(),
            None,
            "all its waits ahead of it too"
        );
    }

    #[test]
    fn a_job_carries_what_its_try_leaves_it_and_is_the_same_job_otherwise() {
        const DIGEST: JobKind = JobKind::new("reports:SendDigest");
        let run = |time| ScheduledRun { time };
        let first = run(at(0)).job(DIGEST).unwrap();
        let newer = run(at(60)).job(DIGEST).unwrap();
        let job = QueuedJob::new(
            JobId::generate(),
            DIGEST.name(),
            first.payload(),
            at(0),
            at(0),
            Some("trace".to_owned()),
        );
        let mut claimed = ClaimedJob::new(job.clone(), Lease::new("token"));

        claimed.carry(newer.payload());

        assert_eq!(claimed.job().payload(), newer.payload());
        let told: ScheduledRun = claimed.to_job(DIGEST).payload().unwrap();
        assert_eq!(told, run(at(60)), "this try is told it too");
        claimed.carry(first.payload());
        assert_eq!(claimed, ClaimedJob::new(job, Lease::new("token")));
    }

    #[test]
    fn a_key_is_kept_as_its_hash_or_a_code_and_never_shown() {
        let key = UniqueKey::of("ada@example.com");

        assert_eq!(key, UniqueKey::of("ada@example.com"));
        assert_ne!(key, UniqueKey::of("Ada@example.com"));
        let hash = key.hash().expect("its hash").as_slice();
        assert_eq!(UniqueKey::from_kept(Some(hash), None), Some(key));
        assert_eq!(UniqueKey::from_kept(Some(&[0; 31]), None), None);
        assert_eq!(UniqueKey::from_kept(None, None), None);
        assert_eq!(key.by_its_code(), key, "it has none yet");
        let both = key.with_code([7; 32]);
        assert_eq!(UniqueKey::from_kept(Some(hash), Some(&[7; 32])), Some(both));
        let code = UniqueKey::from_kept(None, Some(&[7; 32]));
        assert_eq!(code, Some(both.by_its_code()));
        assert_eq!(both.by_its_code().hash(), None);
        assert_eq!(format!("{key:?}"), "UniqueKey(<redacted>)");
        assert_eq!(format!("{both:?}"), "UniqueKey(<redacted>)");
        let job = QueuedJob::new(JobId::generate(), "files:Sweep", "{}", at(0), at(0), None)
            .with_unique_key(Some(key));
        assert_eq!(job.unique_key(), Some(key));
        assert!(format!("{job:?}").contains("UniqueKey(<redacted>)"));
    }

    /// Else a job of one tenant's would keep another's from being queued.
    #[test]
    fn a_key_is_another_one_in_each_tenant_and_outside_of_them() {
        let (acme, globex) = (TenantId::generate(), TenantId::generate());
        let key = UniqueKey::in_tenant(acme, "files/1");

        assert_eq!(key, UniqueKey::in_tenant(acme, "files/1"));
        assert_ne!(key, UniqueKey::in_tenant(acme, "files/2"));
        assert_ne!(key, UniqueKey::in_tenant(globex, "files/1"));
        assert_ne!(key, UniqueKey::of("files/1"));
        assert_ne!(key, UniqueKey::of(&format!("{acme}files/1")));
    }

    #[test]
    fn a_key_expires_an_hour_after_its_job_is_due_or_at_the_last_moment_there_is() {
        assert_eq!(key_expiry(at(60)), at(60 + 3_600));
        assert_eq!(key_expiry(Timestamp::MAX), Timestamp::MAX);
        let near = Timestamp::MAX - TimeDelta::minutes(1);
        assert_eq!(key_expiry(near), Timestamp::MAX);
    }

    #[test]
    fn an_error_past_the_limit_is_cut_between_characters() {
        let longest = "é".repeat(MAX_ERROR_CHARS);
        assert_eq!(clip_error(&longest), longest, "at the limit, kept whole");
        assert_eq!(
            clip_error(&format!("{longest}ü")),
            format!("{longest}…"),
            "past it, cut after the limit's last character"
        );
    }

    #[test]
    fn an_error_holds_nothing_that_the_database_cannot() {
        let gzip = "502: \u{1f}\u{8b}\u{8}\0\0é";
        let kept = "502: \u{1f}\u{8b}\u{8}\u{fffd}\u{fffd}é";

        assert_eq!(clip_error(gzip), kept);
    }
}
