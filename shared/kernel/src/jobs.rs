//! The background-jobs port every module uses.
//!
//! Work that can wait, or that must outlast a failure of what it calls, is
//! queued as a job. A module declares each kind of job it runs as a
//! [`JobKind`] in `domain/src/jobs.rs`, queues jobs through [`Jobs`] from
//! its use cases, and runs them with a [`JobHandler`] in its application
//! layer. The jobs module implements the port, and the server's worker runs
//! the handlers.
//!
//! A job runs at least once. It can run more than once, as when a worker
//! stops partway through one and another worker takes it over, so a handler
//! must be idempotent: running a job twice must leave things as running it
//! once would. [`Job::id`] stays the same on every try, so that a handler
//! can pass it on as an idempotency key.

use std::{fmt, time::Duration};

use async_trait::async_trait;
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{AppError, TenantId, Timestamp};

/// A kind of job, named `<module>:<Job>` like an action:
/// `files:DeleteContent`. Its module declares it in `domain/src/jobs.rs`
/// and lists it in `JOBS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct JobKind {
    name: &'static str,
    max_attempts: u32,
    timeout: Duration,
    never_swept: bool,
}

impl JobKind {
    /// How many times a job is tried before it is kept as a dead job.
    pub const DEFAULT_MAX_ATTEMPTS: u32 = 10;
    /// How long one try may take before it counts as failed.
    pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            max_attempts: Self::DEFAULT_MAX_ATTEMPTS,
            timeout: Self::DEFAULT_TIMEOUT,
            never_swept: false,
        }
    }

    /// The same kind, tried up to `attempts` times: at least once.
    #[must_use]
    pub const fn with_max_attempts(self, attempts: u32) -> Self {
        Self {
            max_attempts: if attempts == 0 { 1 } else { attempts },
            ..self
        }
    }

    /// The same kind, each try of which may take up to `timeout`.
    #[must_use]
    pub const fn with_timeout(self, timeout: Duration) -> Self {
        Self { timeout, ..self }
    }

    /// The same kind, whose dead jobs the sweep of old dead jobs passes
    /// over: each waits for an admin to retry or delete it, however long
    /// that takes, where others are deleted `JOBS_DEAD_RETENTION_DAYS`
    /// after they died. For a job that is all that is left to finish what
    /// must be finished, such as erasing a deleted user's data.
    #[must_use]
    pub const fn never_swept(self) -> Self {
        Self {
            never_swept: true,
            ..self
        }
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    pub const fn max_attempts(self) -> u32 {
        self.max_attempts
    }

    pub const fn timeout(self) -> Duration {
        self.timeout
    }

    /// Whether its dead jobs wait for an admin however long that takes
    /// ([`never_swept`](Self::never_swept)).
    pub const fn is_never_swept(self) -> bool {
        self.never_swept
    }
}

impl fmt::Display for JobKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

/// A job to queue: its kind, what it needs to know, when it may run, the
/// key it is unique by, if it is, and the tenant it works for, if one is
/// named.
#[derive(Clone, PartialEq, Eq)]
pub struct NewJob {
    kind: JobKind,
    payload: String,
    run_at: Option<Timestamp>,
    unique_key: Option<String>,
    tenant: Option<TenantId>,
}

/// By hand, so that a key never reaches a log: one may be built from an
/// email or another personal value.
impl fmt::Debug for NewJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewJob")
            .field("kind", &self.kind)
            .field("payload", &self.payload)
            .field("run_at", &self.run_at)
            .field(
                "unique_key",
                &self.unique_key.as_ref().map(|_| "<redacted>"),
            )
            .field("tenant", &self.tenant)
            .finish()
    }
}

impl NewJob {
    /// A job of `kind`, which gets `payload` as JSON. Put ids in the
    /// payload rather than whole records, so that the job reads what is
    /// current when it runs. Never put a secret in it: payloads wait in the
    /// queue, and admins see those of the jobs that die.
    pub fn new(kind: JobKind, payload: &impl Serialize) -> Result<Self, AppError> {
        Ok(Self {
            kind,
            payload: serde_json::to_string(payload).map_err(AppError::internal)?,
            run_at: None,
            unique_key: None,
            tenant: None,
        })
    }

    /// The same job, not run before `at`.
    #[must_use]
    pub fn at(self, at: Timestamp) -> Self {
        Self {
            run_at: Some(at),
            ..self
        }
    }

    /// The same job, unique by `key` among the jobs of its kind: while a
    /// job of its kind with that key waits or runs, queuing this one
    /// queues nothing, and [`Jobs::enqueue`] returns the id of the job that
    /// holds the key. The jobs module holds a key until an hour past its
    /// job's time, or past the end of a worker's lease on it: a job that
    /// waits longer for a worker loses its key, and a dispatch with the key
    /// then queues another. Build the key from what makes two jobs the same
    /// work, such as the id of what the job rebuilds. The jobs module
    /// keeps only a hash of it, and never logs it.
    #[must_use]
    pub fn unique_by(self, key: impl Into<String>) -> Self {
        Self {
            unique_key: Some(key.into()),
            ..self
        }
    }

    /// The same job, which works for `tenant`: what it reads and writes is
    /// that tenant's. Only what the system does for each tenant in turn names
    /// one, such as a sweep, and a webhook whose news is about one. Any other
    /// job works for whom the work that queues it does, and `framework` says
    /// so; and it refuses one that a tenant's request queues for another
    /// tenant.
    #[must_use]
    pub fn in_tenant(self, tenant: TenantId) -> Self {
        Self {
            tenant: Some(tenant),
            ..self
        }
    }

    pub fn kind(&self) -> JobKind {
        self.kind
    }

    /// The payload, as JSON.
    pub fn payload(&self) -> &str {
        &self.payload
    }

    /// The earliest the job may run: `None` for as soon as a worker is free.
    pub fn run_at(&self) -> Option<Timestamp> {
        self.run_at
    }

    /// The key the job is unique by, if it is ([`unique_by`](Self::unique_by)).
    pub fn unique_key(&self) -> Option<&str> {
        self.unique_key.as_deref()
    }

    /// The tenant it works for, if one is named
    /// ([`in_tenant`](Self::in_tenant)).
    pub fn tenant(&self) -> Option<TenantId> {
        self.tenant
    }
}

/// Queues jobs. The jobs module implements it, and `framework` gives the
/// implementation to every module that queues jobs.
///
/// Queue a job once the change it follows is saved: modules keep their data
/// apart, so the two cannot share a transaction. If queuing fails, the
/// change has happened anyway. Return the error, or log it when the job was
/// only a clean-up.
///
/// An error does not prove that the job will not run: the queue may have
/// taken it and its answer been lost, or may take it once the caller was
/// told that it waited too long.
#[async_trait]
pub trait Jobs: Send + Sync {
    /// Queues `job`, to run once its time has come and a worker is free,
    /// and returns its id. Fails if no module declares its kind.
    ///
    /// A job [unique by a key](NewJob::unique_by) is queued only while no
    /// job of its kind with that key waits or runs: otherwise nothing is
    /// queued, and this returns the id of the job that does. While another
    /// call is still queuing that job, this waits for it, and fails after a
    /// few seconds: the id it returns is always that of a job that was
    /// queued. A key is held for up to an hour past its job's time, as
    /// `unique_by` says.
    async fn enqueue(&self, job: NewJob) -> Result<Uuid, AppError>;

    /// Queues `job` as [`enqueue`](Self::enqueue) does, but returns at once,
    /// and calls `failed` with the error if that fails. For a caller that
    /// succeeds whether the job is queued or not, and must not take longer
    /// for it: one that took longer would tell its own caller that it had
    /// something to queue.
    ///
    /// Nothing is queued, and `failed` is not called, if the process is
    /// killed first. So something must look for work whose job is missing,
    /// as the notifications module does for emails.
    fn enqueue_without_waiting(&self, job: NewJob, failed: Box<dyn FnOnce(AppError) + Send>);
}

/// One try of a job, as its handler gets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    id: Uuid,
    kind: JobKind,
    payload: String,
    attempt: u32,
    enqueued_at: Timestamp,
    tenant: Option<TenantId>,
}

impl Job {
    /// What the jobs module gives a handler, and what tests build to call
    /// one.
    pub fn new(
        id: Uuid,
        kind: JobKind,
        payload: impl Into<String>,
        attempt: u32,
        enqueued_at: Timestamp,
    ) -> Self {
        Self {
            id,
            kind,
            payload: payload.into(),
            attempt,
            enqueued_at,
            tenant: None,
        }
    }

    /// The same job, of `tenant`, or of the deployment itself.
    #[must_use]
    pub fn in_tenant(self, tenant: Option<TenantId>) -> Self {
        Self { tenant, ..self }
    }

    /// The same on every try, and when an admin retries a dead job: an
    /// idempotency key for what the job calls.
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn kind(&self) -> JobKind {
        self.kind
    }

    /// Which try this is: 1 for the first.
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// When it was queued: the same on every try, and when an admin retries
    /// a dead job.
    pub fn enqueued_at(&self) -> Timestamp {
        self.enqueued_at
    }

    /// The tenant it works for, or `None` for the deployment itself. What its
    /// handler reads and writes is theirs, without asking this.
    pub fn tenant(&self) -> Option<TenantId> {
        self.tenant
    }

    /// The payload, as `T`. Fails with `job.invalid_payload` if it is not
    /// one: a validation error, so the job is not tried again.
    pub fn payload<T: DeserializeOwned>(&self) -> Result<T, AppError> {
        serde_json::from_str(&self.payload).map_err(|err| {
            AppError::validation(
                "job.invalid_payload",
                format!(
                    "the payload of this {} job cannot be read: {err}",
                    self.kind
                ),
            )
        })
    }
}

/// Runs the jobs of one kind. A module implements it in its application
/// layer, and `framework` gives each handler, with its kind, to the worker.
#[async_trait]
pub trait JobHandler: Send + Sync {
    /// Runs `job`, as the system: a handler that calls use cases passes
    /// them `Actor::system()`, and does no more than the use case that
    /// queued the job allowed. The error it returns says what becomes of
    /// the job:
    /// - an `Internal` one, such as a store that does not answer, fails the
    ///   try, and the job is tried again later, with a longer wait after
    ///   each failure;
    /// - one that says when to try again
    ///   ([`AppError::too_many_requests`]) puts the job off until then, a
    ///   second to a day from now, and the try does not count: as when what
    ///   the job calls asks its callers to wait. Nothing else limits how
    ///   often a job is put off, so the handler decides when to give up;
    /// - the one that [`FeatureFlags::still_on`](crate::FeatureFlags::still_on)
    ///   fails with where the feature's module is off in this process leaves
    ///   the job to a worker of another, and the try does not count;
    /// - any other kind, such as `NotFound` or `Validation`, says that the
    ///   job can never succeed, and it is kept as a dead job at once.
    async fn handle(&self, job: &Job) -> Result<(), AppError>;
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    const DELETE_CONTENT: JobKind = JobKind::new("files:DeleteContent");

    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    struct Payload {
        key: String,
    }

    #[test]
    fn kinds_have_defaults_that_each_one_can_change() {
        let slow = DELETE_CONTENT
            .with_max_attempts(3)
            .with_timeout(Duration::from_secs(300));

        assert_eq!(DELETE_CONTENT.max_attempts(), JobKind::DEFAULT_MAX_ATTEMPTS);
        assert_eq!(DELETE_CONTENT.timeout(), JobKind::DEFAULT_TIMEOUT);
        assert_eq!((slow.max_attempts(), slow.timeout().as_secs()), (3, 300));
        assert_eq!(DELETE_CONTENT.with_max_attempts(0).max_attempts(), 1);
        assert_eq!(slow.to_string(), "files:DeleteContent");
        assert!(!DELETE_CONTENT.is_never_swept());
        let kept = slow.never_swept();
        assert!(kept.is_never_swept());
        assert_eq!((kept.max_attempts(), kept.timeout().as_secs()), (3, 300));
    }

    #[test]
    fn a_payload_goes_in_as_json_and_comes_back_out() {
        let payload = Payload {
            key: "files/1".to_owned(),
        };
        let at = Timestamp::from_timestamp(1_800_000_000, 0).unwrap();

        let new = NewJob::new(DELETE_CONTENT, &payload).unwrap().at(at);
        let job = Job::new(Uuid::nil(), new.kind(), new.payload(), 1, at);

        assert_eq!(new.payload(), r#"{"key":"files/1"}"#);
        assert_eq!(new.run_at(), Some(at));
        assert_eq!(job.payload::<Payload>().unwrap(), payload);
    }

    #[test]
    fn a_job_works_for_the_deployment_unless_it_names_a_tenant() {
        let new = NewJob::new(DELETE_CONTENT, &"files/1").unwrap();
        let job = Job::new(Uuid::nil(), new.kind(), "{}", 1, Timestamp::UNIX_EPOCH);
        let acme = TenantId::generate();

        assert_eq!((new.tenant(), job.tenant()), (None, None));
        assert_eq!(new.in_tenant(acme).tenant(), Some(acme));
        assert_eq!(job.clone().in_tenant(Some(acme)).tenant(), Some(acme));
        assert_eq!(job.in_tenant(None).tenant(), None);
    }

    #[test]
    fn a_job_is_unique_by_a_key_only_when_given_one_and_never_shows_it() {
        let plain = NewJob::new(DELETE_CONTENT, &"files/1").unwrap();
        let unique = plain.clone().unique_by("ada@example.com");

        assert_eq!(plain.unique_key(), None);
        assert_eq!(unique.unique_key(), Some("ada@example.com"));
        assert_eq!(
            (unique.kind(), unique.payload()),
            (plain.kind(), plain.payload())
        );
        let shown = format!("{unique:?}");
        assert!(!shown.contains("ada@example.com"), "{shown}");
        assert!(shown.contains("<redacted>"), "{shown}");
    }

    #[test]
    fn a_payload_that_cannot_be_read_is_never_tried_again() {
        let job = Job::new(
            Uuid::nil(),
            DELETE_CONTENT,
            "[1, 2]",
            1,
            Timestamp::UNIX_EPOCH,
        );

        let err = job.payload::<Payload>().unwrap_err();

        assert_eq!(err.code(), "job.invalid_payload");
        assert_eq!(err.kind(), crate::ErrorKind::Validation);
    }
}
