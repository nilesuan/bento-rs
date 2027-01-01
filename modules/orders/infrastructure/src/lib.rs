//! Adapters for the orders domain's ports. `CustomerDirectory` is answered
//! by the users module, through a bridge in `server`, and can be cached
//! here: this crate depends on no other module.
//!
//! [`PgOrderRepository`] and [`InMemoryOrderRepository`] are each an
//! [`OrderRepository`](orders_domain::OrderRepository) and a
//! [`ChangeLog`](orders_domain::ChangeLog), for the records of the orders
//! cancelled by someone other than their customer.

mod customers;
mod memory;
mod postgres;

pub use customers::CachedCustomerDirectory;
pub use memory::InMemoryOrderRepository;
pub use postgres::PgOrderRepository;

use platform::tenants::Table;
use sqlx::migrate::Migrator;

/// The orders module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Whose rows each of the module's tables holds.
pub const TABLES: &[Table] = &[
    Table::of_tenants("orders.orders"),
    Table::of_tenants("orders.changes"),
];
