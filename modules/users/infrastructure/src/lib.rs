//! Adapters for the users domain's ports.

mod memory;
mod postgres;

pub use memory::InMemoryUserRepository;
pub use postgres::{ENCRYPTED, PgUserRepository};

use platform::tenants::Table;
use sqlx::migrate::Migrator;

/// The users module's migrations (`migrations/`, embedded at compile time).
/// Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Whose rows the module's tables hold (ADR 0220).
pub const TABLES: &[Table] = &[
    Table::of_the_deployment(
        "users.users",
        "a person has one account, whichever tenants they are in",
    ),
    Table::of_the_deployment("users.erasures", "they are of accounts"),
    Table::of_the_deployment("users.changes", "they are of accounts"),
    Table::of_the_deployment("users.data_keys", "one key encrypts every account"),
];
