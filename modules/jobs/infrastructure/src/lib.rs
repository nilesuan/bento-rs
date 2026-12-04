//! Adapters for the jobs domain's ports: [`PgJobQueue`], [`SqsJobQueue`],
//! [`RabbitJobQueue`] and [`InMemoryJobQueue`] for
//! [`JobQueue`](jobs_domain::JobQueue), and
//! [`PgDeadJobRepository`] and [`InMemoryDeadJobRepository`] for
//! [`DeadJobRepository`](jobs_domain::DeadJobRepository). Dead jobs stay in
//! Postgres whatever the queue.
//!
//! `tests/contract.rs` runs the same checks against each: passing them is
//! what lets one replace another.

mod memory;
mod message;
mod postgres;
mod rabbitmq;
mod sqs;

pub use memory::{InMemoryDeadJobRepository, InMemoryJobQueue};
pub use postgres::{PgDeadJobRepository, PgJobQueue};
pub use rabbitmq::RabbitJobQueue;
pub use sqs::SqsJobQueue;

use sqlx::migrate::Migrator;

/// The jobs module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
