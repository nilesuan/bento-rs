//! Features use cases, one file each, [`RolloutFlags`]: the
//! `kernel::FeatureFlags` that `server` gives to every module, and
//! [`RemoveFromRollouts`], which erases a deleted user.

mod erase_user;
mod flags;
mod list_enabled_features;
mod list_features;
mod update_feature;
mod view;

use std::sync::Arc;

use features_domain::{FeatureCatalog, FeatureStore};
use kernel::{Authorizer, Clock, UserEraser};

pub use erase_user::RemoveFromRollouts;
pub use flags::RolloutFlags;
pub use list_enabled_features::ListEnabledFeatures;
pub use list_features::ListFeatures;
pub use update_feature::{UpdateFeature, UpdateFeatureInput};
pub use view::{FeatureView, RolloutView};

/// Every features use case, cloned into each transport (REST, GraphQL),
/// and the flags that other modules ask.
#[derive(Clone)]
pub struct FeaturesUseCases {
    pub list_features: ListFeatures,
    pub update_feature: UpdateFeature,
    pub list_enabled_features: ListEnabledFeatures,
    /// Whether a feature is on for a caller: `server` gives it to every
    /// module that has use cases behind a feature.
    pub flags: Arc<RolloutFlags>,
    remove_from_rollouts: RemoveFromRollouts,
}

impl FeaturesUseCases {
    /// `authorizer` decides what each caller may do: the access module's,
    /// in the server. `catalog` holds every feature the modules declare.
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        store: Arc<dyn FeatureStore>,
        catalog: FeatureCatalog,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let catalog = Arc::new(catalog);
        Self {
            list_features: ListFeatures::new(authorizer.clone(), store.clone(), catalog.clone()),
            update_feature: UpdateFeature::new(
                authorizer.clone(),
                store.clone(),
                catalog.clone(),
                clock.clone(),
            ),
            remove_from_rollouts: RemoveFromRollouts::new(store.clone(), clock),
            list_enabled_features: ListEnabledFeatures::new(
                authorizer,
                store.clone(),
                catalog.clone(),
            ),
            flags: Arc::new(RolloutFlags::new(store, catalog)),
        }
    }

    /// What erases a deleted user's data in the module: `server` gives it
    /// to the users module (ADR 0042).
    pub fn user_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(self.remove_from_rollouts.clone())
    }
}

/// Test doubles shared by the use-case tests. Authorization is faked with
/// `kernel::testing::FakeAuthorizer`: these tests check which question a
/// use case asks and what it does with each answer. What the real policies
/// allow is tested end to end, in `server/tests/api/`.
#[cfg(test)]
mod testing {
    use std::sync::Arc;

    use chrono::DateTime;
    use features_domain::{FeatureCatalog, FeatureState, FeatureStore, Rollout};
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::{Feature, FixedClock};
    use uuid::Uuid;

    pub const REORDER: Feature = Feature::new("orders:Reorder", "Place an order again.");
    pub const THUMBNAILS: Feature = Feature::new("files:Thumbnails", "Thumbnails of images.");

    pub fn clock() -> FixedClock {
        FixedClock(DateTime::from_timestamp(1_767_225_600, 0).unwrap())
    }

    pub fn catalog() -> Arc<FeatureCatalog> {
        Arc::new(FeatureCatalog::new([REORDER, THUMBNAILS]).unwrap())
    }

    /// Stores `rollout` for `feature`, as an admin would have set it.
    pub async fn set(store: &InMemoryFeatureStore, feature: &str, rollout: Rollout) {
        store
            .save(&FeatureState {
                name: feature.to_owned(),
                rollout,
                updated_at: clock().0,
                updated_by: Some(Uuid::now_v7()),
            })
            .await
            .unwrap();
    }
}
