//! Adapters for the access domain's ports.

mod memory;
mod postgres;
mod users;

pub use memory::{InMemoryRoleRepository, default_roles};
pub use postgres::PgRoleRepository;
pub use users::UsersKnownUsers;

use sqlx::migrate::Migrator;

/// The access module's migrations (`migrations/`, embedded at compile
/// time), which also define the roles. Schema and history table come from
/// `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
