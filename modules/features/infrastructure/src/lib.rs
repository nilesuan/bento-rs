//! Adapters for the features domain's port,
//! [`FeatureStore`](features_domain::FeatureStore): [`PgFeatureStore`] and
//! [`InMemoryFeatureStore`].
//!
//! `tests/contract.rs` runs the same checks against both: passing them is
//! what lets one replace the other.

mod memory;
mod postgres;

pub use memory::InMemoryFeatureStore;
pub use postgres::PgFeatureStore;

use sqlx::migrate::Migrator;

/// The features module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
