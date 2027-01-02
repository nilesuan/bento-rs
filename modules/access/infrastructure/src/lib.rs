//! Adapters for the access domain's ports. `KnownPrincipals` is answered by
//! the users and identity modules, through a bridge in `framework`: this crate
//! depends on no other module.

mod memory;
mod postgres;

pub use memory::InMemoryAccessStore;
pub use postgres::{PgAccessStore, SIGNED, TABLES};

use sqlx::migrate::Migrator;

/// The access module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`. The built-in
/// roles and policies are not in them: `InstallBuiltIns` writes those at
/// startup, from the code.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
