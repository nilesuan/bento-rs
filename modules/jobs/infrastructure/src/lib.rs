//! Adapters for the jobs domain's ports: [`PgJobQueue`] and
//! [`InMemoryJobQueue`] for [`JobQueue`](jobs_domain::JobQueue), and
//! [`PgDeadJobRepository`] and [`InMemoryDeadJobRepository`] for
//! [`DeadJobRepository`](jobs_domain::DeadJobRepository).
//!
//! `tests/contract.rs` runs the same checks against each: passing them is
//! what lets one replace another.

mod memory;
mod postgres;

pub use memory::{InMemoryDeadJobRepository, InMemoryJobQueue};
pub use postgres::{PgDeadJobRepository, PgJobQueue};

use sqlx::migrate::Migrator;

/// The jobs module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
