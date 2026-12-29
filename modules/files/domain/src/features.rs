//! The files features, for `kernel::FeatureFlags`.
//!
//! Each one is off until an admin turns it on
//! (`PUT /api/v1/features/<name>`). Never reuse a name, or the old rollout
//! comes back with it.

use kernel::Feature;

/// The daily sweep's removals of the contents that no file record names, a
/// day after the store took them (ADR 0164). While it is off, the sweep
/// only counts them.
///
/// This flag stays (ADR 0171). It is how whoever runs the server stops the
/// removals at once, as before a database is restored from a backup, and
/// lets them go on, without a restart. It is on for everyone or for no one,
/// since only the system asks for it.
pub const SWEEP_UNUSED_CONTENT: Feature = Feature::new(
    "files:SweepUnusedContent",
    "The daily sweep removes the contents in the store that no file record \
     names, a day after they were stored. While it is off, the sweep only \
     counts them, in its log line.",
)
.lasting()
.all_or_nothing();

/// Every files feature, for the features module's catalog.
pub const FEATURES: &[Feature] = &[SWEEP_UNUSED_CONTENT];
