//! Features use cases, one file each, [`RolloutFlags`]: the
//! `kernel::FeatureFlags` that `framework` gives to every module,
//! [`RemoveFromRollouts`], which erases a deleted user, and the records of
//! the rollouts that were set, for the audit module.

mod change_records;
mod erase_user;
mod flags;
mod list_enabled_features;
mod list_features;
mod update_feature;
mod view;

use std::sync::Arc;

use features_domain::{ChangeLog, FeatureCatalog, FeatureStore};
use kernel::{Authorizer, ChangeRecords, Clock, FeatureFlags, UserEraser};

use crate::change_records::Records;

pub use erase_user::RemoveFromRollouts;
/// Re-exported so that transports give out and read a rollout's version
/// without depending on the domain (ADR 0083).
pub use features_domain::RolloutVersion;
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
    /// Whether a feature is on for a caller: `framework` wraps it, to count
    /// what is asked, and gives it to every module that has use cases behind
    /// a feature.
    pub flags: Arc<dyn FeatureFlags>,
    remove_from_rollouts: RemoveFromRollouts,
    changes: Arc<dyn ChangeLog>,
}

impl FeaturesUseCases {
    /// `authorizer` decides what each caller may do: the access module's,
    /// in the server. `changes` reads the records that `store` saves with
    /// each rollout. `catalog` holds every feature the modules declare.
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        store: Arc<dyn FeatureStore>,
        changes: Arc<dyn ChangeLog>,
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
            changes,
        }
    }

    /// The records of the rollouts that were set: `framework` gives them to
    /// the audit module, for admins' one list of changes (ADR 0047).
    pub fn change_records(&self) -> Arc<dyn ChangeRecords> {
        Arc::new(Records(self.changes.clone()))
    }

    /// What erases a deleted user's data in the module: `framework` gives it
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

    use features_domain::{
        FeatureCatalog, FeatureState, FeatureStore, Rollout,
        authorization::{UPDATE_FEATURE, feature},
    };
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::{Actor, Change, Feature, FixedClock, Timestamp};
    use uuid::Uuid;

    pub const REORDER: Feature = Feature::new("orders:Reorder", "Place an order again.");
    pub const THUMBNAILS: Feature = Feature::new("files:Thumbnails", "Thumbnails of images.");
    /// One that stays, and that the system asks for.
    pub const SLACK: Feature = Feature::new("notifications:Slack", "Send alerts to Slack.")
        .lasting()
        .all_or_nothing();

    pub fn clock() -> FixedClock {
        FixedClock(Timestamp::from_timestamp(1_767_225_600, 0).unwrap())
    }

    pub fn catalog() -> Arc<FeatureCatalog> {
        Arc::new(FeatureCatalog::new([REORDER, THUMBNAILS, SLACK]).unwrap())
    }

    /// Stores `rollout` for `name`, as an admin would have set it.
    pub async fn set(store: &InMemoryFeatureStore, name: &str, rollout: Rollout) {
        let admin = Uuid::now_v7();
        let change = Change::new(
            &Actor::user(admin),
            UPDATE_FEATURE,
            feature(name),
            clock().0,
        );
        store
            .save(
                &FeatureState {
                    name: name.to_owned(),
                    rollout,
                    updated_at: clock().0,
                    updated_by: Some(admin),
                },
                None,
                &change,
            )
            .await
            .unwrap();
    }
}
