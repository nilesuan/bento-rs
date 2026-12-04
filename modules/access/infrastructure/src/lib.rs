//! Adapters for the access domain's ports.

mod memory;
mod postgres;
mod users;

pub use memory::InMemoryAccessStore;
pub use postgres::PgAccessStore;
pub use users::UsersKnownUsers;

use sqlx::migrate::Migrator;

/// The access module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`. The built-in
/// roles and policies are not in them: `InstallBuiltIns` writes those at
/// startup, from the code.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
