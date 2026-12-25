use std::sync::Arc;

use async_trait::async_trait;
use features_domain::{FeatureCatalog, FeatureStore};
use kernel::{Actor, Feature, FeatureFlags};

/// The features module's [`FeatureFlags`], which `framework` gives to every
/// module: a feature is on for a caller when the rollout an admin set for
/// it includes them.
///
/// It answers off for a feature that no module declares, and off when the
/// store fails, logging why: a failure never turns a feature on. Rollouts
/// are read on each call, so a change applies from the next request.
pub struct RolloutFlags {
    store: Arc<dyn FeatureStore>,
    catalog: Arc<FeatureCatalog>,
}

impl RolloutFlags {
    pub fn new(store: Arc<dyn FeatureStore>, catalog: Arc<FeatureCatalog>) -> Self {
        Self { store, catalog }
    }
}

#[async_trait]
impl FeatureFlags for RolloutFlags {
    // authorization: the FeatureFlags port, which a use case asks about its
    // caller before its Authorizer (AGENTS.md rule 15); no request calls it
    // (ADR 0080).
    async fn is_on(&self, actor: &Actor, feature: Feature) -> bool {
        if self.catalog.find(feature.name()).is_none() {
            tracing::warn!(
                feature = feature.name(),
                "a feature that no module declares is off; list it in its module's FEATURES"
            );
            return false;
        }
        match self.store.find(feature.name()).await {
            Ok(Some(state)) => state.rollout.includes(feature.name(), actor),
            Ok(None) => false,
            Err(err) => {
                tracing::warn!(
                    feature = feature.name(),
                    error = ?err,
                    "the feature's rollout cannot be read, so it is off for this request"
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use features_domain::{FeatureState, Rollout};
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::{AppError, Timestamp};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{REORDER, THUMBNAILS, catalog, set};

    fn flags(store: &InMemoryFeatureStore) -> RolloutFlags {
        RolloutFlags::new(Arc::new(store.clone()), catalog())
    }

    #[tokio::test]
    async fn every_feature_is_off_until_its_rollout_is_set() {
        let store = InMemoryFeatureStore::default();
        let flags = flags(&store);

        for caller in [
            Actor::user(Uuid::now_v7()),
            Actor::anonymous(),
            Actor::system(),
        ] {
            assert!(!flags.is_on(&caller, REORDER).await);
        }
    }

    #[tokio::test]
    async fn a_feature_is_on_for_whoever_its_rollout_includes() {
        let store = InMemoryFeatureStore::default();
        let ada = Uuid::now_v7();
        set(
            &store,
            REORDER.name(),
            Rollout::new(false, 0, [ada]).unwrap(),
        )
        .await;
        set(
            &store,
            THUMBNAILS.name(),
            Rollout::new(true, 0, []).unwrap(),
        )
        .await;
        let flags = flags(&store);

        assert!(flags.is_on(&Actor::user(ada), REORDER).await);
        assert!(!flags.is_on(&Actor::user(Uuid::now_v7()), REORDER).await);
        assert!(flags.is_on(&Actor::anonymous(), THUMBNAILS).await);
    }

    #[tokio::test]
    async fn a_feature_no_module_declares_is_off_whatever_is_stored() {
        let store = InMemoryFeatureStore::default();
        let undeclared = Feature::new("orders:Refunds", "Not in the catalog.");
        set(
            &store,
            undeclared.name(),
            Rollout::new(true, 0, []).unwrap(),
        )
        .await;

        assert!(!flags(&store).is_on(&Actor::system(), undeclared).await);
    }

    /// A store that is down.
    struct Down;

    #[async_trait]
    impl FeatureStore for Down {
        async fn find(&self, _: &str) -> Result<Option<FeatureState>, AppError> {
            Err(AppError::internal("the database does not answer"))
        }

        async fn list(&self) -> Result<Vec<FeatureState>, AppError> {
            Err(AppError::internal("the database does not answer"))
        }

        async fn save(
            &self,
            _: &FeatureState,
            _: Option<Timestamp>,
            _: &kernel::Change,
        ) -> Result<(), AppError> {
            Err(AppError::internal("the database does not answer"))
        }

        async fn forget_user(&self, _: Uuid, _: Timestamp) -> Result<(), AppError> {
            Err(AppError::internal("the database does not answer"))
        }
    }

    #[tokio::test]
    async fn a_store_that_fails_turns_features_off_without_failing() {
        let flags = RolloutFlags::new(Arc::new(Down), catalog());

        assert!(!flags.is_on(&Actor::system(), REORDER).await);
        let err = flags.require(&Actor::system(), REORDER).await.unwrap_err();
        assert_eq!(err.code(), "feature.unavailable");
    }
}
