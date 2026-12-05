//! The orders features that are being released, for `kernel::FeatureFlags`.
//!
//! Each one is off until an admin turns it on
//! (`PUT /api/v1/features/<name>`). Once a feature is on for everyone and
//! has proved itself, delete it here along with its checks: its code then
//! simply runs. Never reuse a name, or the old rollout comes back with it.

use kernel::Feature;

/// Placing an order again, with the same total.
pub const REORDER: Feature = Feature::new(
    "orders:Reorder",
    "Customers can place an order again, with the same total: POST \
     /api/v1/orders/{id}/reorder and the reorder mutation.",
);

/// Every orders feature, for the features module's catalog.
pub const FEATURES: &[Feature] = &[REORDER];
