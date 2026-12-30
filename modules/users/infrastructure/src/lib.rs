//! Adapters for the users domain's ports.

mod memory;
mod postgres;

pub use memory::InMemoryUserRepository;
pub use postgres::{ENCRYPTED, PgUserRepository};

use sqlx::migrate::Migrator;

/// The users module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
