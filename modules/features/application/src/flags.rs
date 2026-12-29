use std::sync::Arc;

use async_trait::async_trait;
use features_domain::{FeatureCatalog, FeatureStore, Rollout};
use kernel::{Actor, AppError, Feature, FeatureFlags};

/// The features module's [`FeatureFlags`], which `framework` gives to every
/// module: a feature is on for a caller when the rollout an admin set for
/// it includes them.
///
/// It answers off for a feature that no module declares, and off when the
/// store fails, logging why: a failure never turns a feature on. Work that
/// waits in a queue can wait for the store too, so [`check`](Self::check)
/// fails with it. Rollouts are read on each call, so a change applies from
/// the next request, and the next job.
pub struct RolloutFlags {
    store: Arc<dyn FeatureStore>,
    catalog: Arc<FeatureCatalog>,
}

impl RolloutFlags {
    pub fn new(store: Arc<dyn FeatureStore>, catalog: Arc<FeatureCatalog>) -> Self {
        Self { store, catalog }
    }

    /// The rollout of `feature`, now: one that includes no one where none
    /// was set, or no module declares the feature.
    async fn rollout(&self, feature: Feature) -> Result<Rollout, AppError> {
        if self.catalog.find(feature.name()).is_none() {
            tracing::warn!(
                feature = feature.name(),
                "a feature that no module declares is off; list it in its module's FEATURES"
            );
            return Ok(Rollout::off());
        }
        let state = self.store.find(feature.name()).await?;
        Ok(state.map_or_else(Rollout::off, |state| state.rollout))
    }

    /// The same, for a request: off in doubt.
    async fn rollout_or_off(&self, feature: Feature) -> Rollout {
        self.rollout(feature).await.unwrap_or_else(|err| {
            tracing::warn!(
                feature = feature.name(),
                error = ?err,
                "the feature's rollout cannot be read, so it is off for this request"
            );
            Rollout::off()
        })
    }
}

#[async_trait]
impl FeatureFlags for RolloutFlags {
    // authorization: the FeatureFlags port, which a use case asks about its
    // caller before its Authorizer (AGENTS.md rule 15); no request calls it
    // (ADR 0080).
    async fn is_on(&self, actor: &Actor, feature: Feature) -> bool {
        self.rollout_or_off(feature).await.includes(feature, actor)
    }

    async fn is_on_for_anyone(&self, feature: Feature) -> bool {
        self.rollout_or_off(feature).await.includes_anyone(feature)
    }

    // authorization: as `is_on`, for the work that a module queued.
    async fn check(&self, actor: &Actor, feature: Feature) -> Result<bool, AppError> {
        Ok(self.rollout(feature).await?.includes(feature, actor))
    }
}

#[cfg(test)]
mod tests {
    use features_domain::{FeatureState, Rollout};
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::{ErrorKind, Timestamp};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{REORDER, SLACK, THUMBNAILS, catalog, set};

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
        assert!(!flags.is_on_for_anyone(REORDER).await);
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
    async fn a_feature_is_on_for_anyone_unless_its_rollout_includes_no_one() {
        let store = InMemoryFeatureStore::default();
        let flags = flags(&store);

        for (rollout, on) in [
            (Rollout::new(false, 0, [Uuid::now_v7()]), true),
            (Rollout::new(false, 1, []), true),
            (Rollout::new(true, 0, []), true),
            (Rollout::new(false, 0, []), false),
        ] {
            let rollout = rollout.unwrap();
            set(&store, REORDER.name(), rollout.clone()).await;
            assert_eq!(flags.is_on_for_anyone(REORDER).await, on, "{rollout:?}");
        }
    }

    /// As one that an earlier release, whose module did not say so, stored.
    #[tokio::test]
    async fn a_rollout_to_some_users_is_off_for_a_feature_that_is_all_or_nothing() {
        let store = InMemoryFeatureStore::default();
        let ada = Uuid::now_v7();
        let some = Rollout::new(false, 100, [ada]).unwrap();
        set(&store, SLACK.name(), some).await;
        let flags = flags(&store);

        assert!(!flags.is_on(&Actor::user(ada), SLACK).await);
        assert!(!flags.check(&Actor::user(ada), SLACK).await.unwrap());
        assert!(!flags.is_on_for_anyone(SLACK).await);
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

        let flags = flags(&store);
        assert!(!flags.is_on(&Actor::system(), undeclared).await);
        assert!(!flags.is_on_for_anyone(undeclared).await);
        assert!(!flags.check(&Actor::system(), undeclared).await.unwrap());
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
        assert!(!flags.is_on_for_anyone(REORDER).await);
        let err = flags.require(&Actor::system(), REORDER).await.unwrap_err();
        assert_eq!(err.code(), "feature.unavailable");
        // What waits in a queue can tell that from off.
        let err = flags.check(&Actor::system(), REORDER).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Internal);
    }
}
