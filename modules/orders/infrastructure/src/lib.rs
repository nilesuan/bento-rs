//! Adapters for the orders domain's ports. `CustomerDirectory` is answered
//! by the users module, through a bridge in `server`, and can be cached
//! here: this crate depends on no other module.

mod customers;
mod memory;
mod postgres;

pub use customers::CachedCustomerDirectory;
pub use memory::InMemoryOrderRepository;
pub use postgres::PgOrderRepository;

use sqlx::migrate::Migrator;

/// The orders module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
