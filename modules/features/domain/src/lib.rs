//! Features domain: the features that are being released, and who each one
//! is on for.
//!
//! Modules declare their features in code (`kernel::Feature`), and the
//! [`FeatureCatalog`] collects them. A feature's [`Rollout`] says who it is
//! on for: everyone, a share of signed-in users, or some of them by id.
//! Every feature is off until an admin sets a rollout for it, so a feature
//! with no stored state is off.

pub mod authorization;
mod catalog;
mod error;
mod ports;
mod rollout;
mod version;

pub use catalog::{FeatureCatalog, FeatureCatalogError};
pub use error::FeatureError;
pub use ports::{ChangeLog, FeatureStore};
pub use rollout::{FeatureState, Rollout, bucket};
pub use version::RolloutVersion;
