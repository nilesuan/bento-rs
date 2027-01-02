//! Adapters for the features domain's ports,
//! [`FeatureStore`](features_domain::FeatureStore) and
//! [`ChangeLog`](features_domain::ChangeLog): [`PgFeatureStore`] and
//! [`InMemoryFeatureStore`], each of which implements both.
//!
//! `tests/contract.rs` runs the same checks against both: passing them is
//! what lets one replace the other.

mod memory;
mod postgres;

pub use memory::InMemoryFeatureStore;
pub use postgres::PgFeatureStore;

use platform::tenants::Table;
use sqlx::migrate::Migrator;

/// The features module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Whose rows the module's tables hold (ADR 0220).
pub const TABLES: &[Table] = &[
    Table::of_the_deployment(
        "features.rollouts",
        "whoever runs the program decides what of it is released, in every tenant",
    ),
    Table::of_the_deployment("features.changes", "they are of rollouts"),
];
