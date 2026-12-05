//! Jobs domain: work that the modules queue, the tries a worker makes at
//! it, and the jobs that die.
//!
//! A module declares each kind of job it runs as a `kernel::JobKind`, and
//! the [`JobCatalog`] collects them. A [`QueuedJob`] waits in the
//! [`JobQueue`] until it is due, and a worker claims it for one try. A try
//! that fails is tried again after [`retry_delay`], up to the kind's
//! number of tries. A job that cannot succeed, or that runs out of tries,
//! becomes a [`DeadJob`], kept in the [`DeadJobRepository`] until an admin
//! retries or deletes it.

pub mod authorization;
mod catalog;
mod error;
mod job;
mod ports;

pub use catalog::{JobCatalog, LONGEST_TIMEOUT};
pub use error::JobsError;
pub use job::{
    ClaimedJob, DeadJob, JobId, Lease, MAX_ERROR_CHARS, MAX_PAYLOAD_BYTES, QueuedJob, clip_error,
    retry_delay,
};
pub use ports::{DeadJobRepository, JobQueue};
