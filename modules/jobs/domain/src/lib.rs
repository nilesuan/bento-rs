//! Jobs domain: work that the modules queue, the tries a worker makes at
//! it, and the jobs that die.
//!
//! A module declares each kind of job it runs as a `kernel::JobKind`, and
//! the [`JobCatalog`] collects them. A [`QueuedJob`] waits in the
//! [`JobQueue`] until it is due, and a worker claims it for one try. A try
//! that fails is tried again after [`retry_delay`], up to the kind's
//! number of tries. A job that cannot succeed, or that runs out of tries,
//! becomes a [`DeadJob`], kept in the [`DeadJobRepository`] until an admin
//! retries or deletes it. A worker that does not know a job's kind, such as
//! an older release's during a rollout, passes it over for a worker that
//! does, for up to [`UNKNOWN_KIND_PATIENCE`]. A job may be unique by a key
//! among the jobs of its kind: its [`UniqueKey`] is kept in [`UniqueKeys`]
//! while it waits or runs, whatever the queue, for up to [`KEY_HOLD`] past
//! the time it is next due. A kind may run on a `kernel::Schedule`:
//! [`Schedules`] keeps how far each has come, so that one instance queues a
//! job for each of its times, and which [`Run`] of it goes, so that two never
//! do.
//!
//! A module also declares the webhooks that it takes from other systems, as
//! `kernel::webhooks::IncomingWebhook`s, which the [`WebhookCatalog`]
//! collects. What a sender signed queues a job of the module's once for each
//! [`WebhookDelivery`], which [`UniqueKeys`] remembers too (ADR 0228).

pub mod authorization;
mod catalog;
mod error;
mod job;
mod ports;
mod webhooks;

pub use catalog::{JobCatalog, LONGEST_TIMEOUT};
pub use error::{JobsError, WEBHOOK_REFUSED};
pub use job::{
    ClaimedJob, DeadJob, JobId, KEY_HOLD, Lease, MAX_ERROR_CHARS, MAX_PAYLOAD_BYTES, QUEUING_HOLD,
    QueuedJob, UNKNOWN_KIND_PATIENCE, UniqueKey, clip_error, key_expiry, pass_over_delay,
    put_off_delay, retry_delay,
};
pub use ports::{
    Backlog, ChangeLog, DeadJobRepository, Deliveries, JobQueue, Run, Schedules, TimeClaim, Turn,
    UniqueKeys, WebhookCounts,
};
pub use webhooks::{Received, Webhook, WebhookCatalog, WebhookDelivery};
