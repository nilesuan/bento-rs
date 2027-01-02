//! Adapters for the jobs domain's ports: [`PgJobQueue`], [`SqsJobQueue`],
//! [`RabbitJobQueue`] and [`InMemoryJobQueue`] for
//! [`JobQueue`](jobs_domain::JobQueue),
//! [`PgDeadJobRepository`] and [`InMemoryDeadJobRepository`] for
//! [`DeadJobRepository`](jobs_domain::DeadJobRepository),
//! [`PgUniqueKeys`] and [`InMemoryUniqueKeys`] for
//! [`UniqueKeys`](jobs_domain::UniqueKeys), and [`PgSchedules`] and
//! [`InMemorySchedules`] for [`Schedules`](jobs_domain::Schedules). Dead
//! jobs, unique keys and schedules stay in Postgres whatever the queue.
//!
//! What a job carries, and why it failed, is encrypted with the module's own
//! key in the tables and in a broker's messages ([`ENCRYPTED`], ADR 0184).
//!
//! `tests/contract.rs` runs the same checks against each: passing them is
//! what lets one replace another.

mod keys;
mod memory;
mod message;
mod patience;
mod postgres;
mod rabbitmq;
mod sqs;
mod wait;

pub use keys::ENCRYPTED;
pub use memory::{
    InMemoryDeadJobRepository, InMemoryJobQueue, InMemorySchedules, InMemoryUniqueKeys,
};
pub use postgres::{PgDeadJobRepository, PgJobQueue, PgSchedules, PgUniqueKeys};
pub use rabbitmq::RabbitJobQueue;
pub use sqs::SqsJobQueue;

use std::time::Duration;

use platform::tenants::Table;
use sqlx::migrate::Migrator;

/// How long a claim on SQS or RabbitMQ may go on taking jobs, retries
/// included: once it runs out, the claim takes no more, and returns those
/// it took, or fails. The server's job worker goes round after each claim,
/// and counts as stuck once it has not for a minute.
const CLAIM_BUDGET: Duration = Duration::from_secs(45);

/// The jobs module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Whose rows the module's tables hold (ADR 0220). A column of each job says
/// which tenant it works for.
pub const TABLES: &[Table] = &[
    Table::of_the_deployment("jobs.jobs", "a worker takes what is due, in every tenant"),
    Table::of_the_deployment(
        "jobs.dead_jobs",
        "whoever runs the program puts right what failed, in every tenant",
    ),
    Table::of_the_deployment(
        "jobs.unique_keys",
        "a worker frees them as it ends a job, and each says which tenant it is of",
    ),
    Table::of_the_deployment(
        "jobs.schedules",
        "a schedule is the program's, and its jobs work for the deployment",
    ),
    Table::of_the_deployment("jobs.changes", "they are of dead jobs"),
    Table::of_the_deployment("jobs.data_keys", "one key encrypts what every job carries"),
];
