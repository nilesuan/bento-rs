//! What the features module asks the authorizer (`kernel::Authorizer`),
//! and the policies it ships, in `policies/`.
//!
//! Every caller may ask which features are on for them, through
//! `FeaturesSelfService`, attached to `authenticated` and `anonymous`:
//! clients need the answer to show or hide what is being released. Support
//! staff see every feature's rollout through `FeaturesReadOnlyAccess`.
//! Changing a rollout needs `FeaturesFullAccess`, which no role has by
//! default; admins have it through `AdministratorAccess`. The access module
//! checks every policy against [`MODULE_ACCESS`].

use kernel::{Action, BuiltInPolicy, ModuleAccess, ResourceType};

/// Seeing every feature, and who it is on for.
pub const LIST_FEATURES: Action = Action::new("features:ListFeatures");
/// Setting who a feature is on for, which turns it on or off.
pub const UPDATE_FEATURE: Action = Action::new("features:UpdateFeature");
/// Asking which features are on for oneself.
pub const LIST_ENABLED_FEATURES: Action = Action::new("features:ListEnabledFeatures");

/// Every feature: what listing acts on.
pub const ALL_FEATURES: &str = kernel::urn!("features", "feature", "*");

/// `urn:bento::features:feature/<name>`, such as `urn:bento::features:feature/orders:Reorder`.
pub fn feature(name: &str) -> String {
    kernel::urn("features", "feature", name)
}

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "features",
    actions: &[LIST_FEATURES, UPDATE_FEATURE, LIST_ENABLED_FEATURES],
    resource_types: &[ResourceType::new("feature").of_the_deployment()],
    condition_keys: &[],
    policies: &[
        BuiltInPolicy {
            name: "FeaturesSelfService",
            description: "Ask which features are on for you.",
            document: include_str!("../policies/FeaturesSelfService.json"),
            attach_to: &["authenticated", "service", "anonymous"],
        },
        BuiltInPolicy {
            name: "FeaturesReadOnlyAccess",
            description: "See every feature and who it is on for.",
            document: include_str!("../policies/FeaturesReadOnlyAccess.json"),
            attach_to: &["support"],
        },
        BuiltInPolicy {
            name: "FeaturesFullAccess",
            description: "See every feature, and turn any of them on or off. Not attached to any \
                          role by default.",
            document: include_str!("../policies/FeaturesFullAccess.json"),
            attach_to: &[],
        },
    ],
    revision: 1,
    retired_policies: &[],
};
