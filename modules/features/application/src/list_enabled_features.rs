use std::sync::Arc;

use features_domain::{
    FeatureCatalog, FeatureStore,
    authorization::{ALL_FEATURES, LIST_ENABLED_FEATURES},
};
use kernel::{Actor, AppError, Authorizer};

/// The names of the features that are on for the caller, by name: what a
/// client shows or hides, so without those that are
/// [unlisted](kernel::Feature::unlisted). Needs
/// `features:ListEnabledFeatures` on `urn:bento::features:feature/*`, which
/// every caller has through `FeaturesSelfService`.
///
/// Unlike `FeatureFlags`, a store that fails is an error here: a client
/// that gets one can keep what it had, instead of hiding everything.
#[derive(Clone)]
pub struct ListEnabledFeatures {
    authorizer: Arc<dyn Authorizer>,
    store: Arc<dyn FeatureStore>,
    catalog: Arc<FeatureCatalog>,
}

impl ListEnabledFeatures {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        store: Arc<dyn FeatureStore>,
        catalog: Arc<FeatureCatalog>,
    ) -> Self {
        Self {
            authorizer,
            store,
            catalog,
        }
    }

    pub async fn execute(&self, actor: &Actor) -> Result<Vec<String>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_ENABLED_FEATURES.on(ALL_FEATURES))
            .await?;
        let states = self.store.list().await?;
        Ok(self
            .catalog
            .features()
            .iter()
            .filter(|feature| !feature.is_unlisted())
            .filter(|feature| {
                states.iter().any(|state| {
                    state.name == feature.name() && state.rollout.includes(**feature, actor)
                })
            })
            .map(|feature| feature.name().to_owned())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use features_domain::Rollout;
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::{Feature, testing::FakeAuthorizer};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{REORDER, SLACK, THUMBNAILS, catalog, set};

    fn list(authorizer: &Arc<FakeAuthorizer>, store: &InMemoryFeatureStore) -> ListEnabledFeatures {
        ListEnabledFeatures::new(authorizer.clone(), Arc::new(store.clone()), catalog())
    }

    #[tokio::test]
    async fn lists_only_what_is_on_for_the_caller() {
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
        set(&store, "orders:Retired", Rollout::new(true, 0, []).unwrap()).await;
        // On for everyone or for no one, whatever was set before it said so.
        set(&store, SLACK.name(), Rollout::new(false, 0, [ada]).unwrap()).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let list = list(&authorizer, &store);

        let for_ada = list.execute(&Actor::user(ada)).await.unwrap();
        let for_anyone = list.execute(&Actor::anonymous()).await.unwrap();

        assert_eq!(for_ada, ["files:Thumbnails", "orders:Reorder"]);
        assert_eq!(for_anyone, ["files:Thumbnails"]);
        assert_eq!(
            authorizer.asked()[0],
            LIST_ENABLED_FEATURES.on(ALL_FEATURES)
        );
    }

    #[tokio::test]
    async fn no_caller_is_told_of_a_feature_that_is_unlisted() {
        const PARCEL_NEWS: Feature =
            Feature::new("orders:ParcelNews", "Hears from the carrier.").unlisted();
        let store = InMemoryFeatureStore::default();
        for feature in [PARCEL_NEWS, THUMBNAILS] {
            set(&store, feature.name(), Rollout::new(true, 0, []).unwrap()).await;
        }
        let list = ListEnabledFeatures::new(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(store),
            Arc::new(FeatureCatalog::new([PARCEL_NEWS, THUMBNAILS]).unwrap()),
        );

        for caller in [Actor::anonymous(), Actor::user(Uuid::now_v7())] {
            let enabled = list.execute(&caller).await.unwrap();
            assert_eq!(enabled, ["files:Thumbnails"]);
        }
    }

    #[tokio::test]
    async fn nothing_is_on_until_an_admin_turns_it_on() {
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let enabled = list(&authorizer, &InMemoryFeatureStore::default())
            .execute(&Actor::user(Uuid::now_v7()))
            .await
            .unwrap();

        assert!(enabled.is_empty());
    }

    #[tokio::test]
    async fn refuses_callers_no_policy_allows() {
        let authorizer = Arc::new(FakeAuthorizer::deny_all());

        let err = list(&authorizer, &InMemoryFeatureStore::default())
            .execute(&Actor::anonymous())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authentication.required");
    }
}
