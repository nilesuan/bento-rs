//! Adapters for the orders domain's ports.

mod customers;
mod memory;
mod postgres;

pub use customers::{CachedCustomerDirectory, UsersCustomerDirectory};
pub use memory::InMemoryOrderRepository;
pub use postgres::PgOrderRepository;

use sqlx::migrate::Migrator;

/// The orders module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
