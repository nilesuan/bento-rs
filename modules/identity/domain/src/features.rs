//! The identity module's feature, for `kernel::FeatureFlags`: off until an
//! admin turns it on (`PUT /api/v1/features/<name>`).

use kernel::Feature;

/// Letting apps into people's accounts (ADR 0165). `AUTH_CONNECTED_APPS`
/// says which apps may ask: while it names none, this opens nothing.
///
/// This flag stays once the feature is on for everyone. It is how whoever
/// runs the server stops every app at once, and lets them go on, without a
/// restart.
pub const CONNECTED_APPS: Feature = Feature::new(
    "identity:ConnectedApps",
    "People can connect apps, such as AI assistants, to their accounts, on the page GET \
     /oauth/authorize, and those apps get tokens. AUTH_CONNECTED_APPS says which apps may ask. \
     Turned off, no app gets anything; the connected ones go on once it is on again.",
);

/// Every identity feature, for the features module's catalog.
pub const FEATURES: &[Feature] = &[CONNECTED_APPS];
