use std::{collections::HashMap, sync::Arc};

use features_domain::{
    FeatureCatalog, FeatureState, FeatureStore,
    authorization::{ALL_FEATURES, LIST_FEATURES},
};
use kernel::{Actor, AppError, Authorizer};

use crate::FeatureView;

/// Every feature the modules declare, by name, with who it is on for: off
/// for those whose rollout was never set. Needs `features:ListFeatures` on
/// `urn:bento::features:feature/*`.
#[derive(Clone)]
pub struct ListFeatures {
    authorizer: Arc<dyn Authorizer>,
    store: Arc<dyn FeatureStore>,
    catalog: Arc<FeatureCatalog>,
}

impl ListFeatures {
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

    pub async fn execute(&self, actor: &Actor) -> Result<Vec<FeatureView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_FEATURES.on(ALL_FEATURES))
            .await?;
        let states: HashMap<String, FeatureState> = self
            .store
            .list()
            .await?
            .into_iter()
            .map(|state| (state.name.clone(), state))
            .collect();
        Ok(self
            .catalog
            .features()
            .iter()
            .map(|feature| FeatureView::new(*feature, states.get(feature.name())))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use features_domain::Rollout;
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::testing::FakeAuthorizer;
    use uuid::Uuid;

    use super::*;
    use crate::{
        RolloutView,
        testing::{REORDER, SLACK, catalog, clock, set},
    };

    fn list(authorizer: &Arc<FakeAuthorizer>, store: &InMemoryFeatureStore) -> ListFeatures {
        ListFeatures::new(authorizer.clone(), Arc::new(store.clone()), catalog())
    }

    #[tokio::test]
    async fn lists_every_declared_feature_off_until_its_rollout_is_set() {
        let store = InMemoryFeatureStore::default();
        let ada = Uuid::now_v7();
        set(
            &store,
            REORDER.name(),
            Rollout::new(false, 5, [ada]).unwrap(),
        )
        .await;
        set(&store, "orders:Retired", Rollout::new(true, 0, []).unwrap()).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let features = list(&authorizer, &store)
            .execute(&Actor::user(Uuid::now_v7()))
            .await
            .unwrap();

        let names: Vec<&str> = features.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            ["files:Thumbnails", "notifications:Slack", "orders:Reorder"]
        );
        let thumbnails = &features[0];
        assert_eq!(thumbnails.rollout, RolloutView::default());
        assert_eq!(thumbnails.updated_at, None);
        assert_eq!(thumbnails.description, "Thumbnails of images.");
        let reorder = &features[2];
        assert_eq!(
            reorder.rollout,
            RolloutView {
                everyone: false,
                percent: 5,
                users: vec![ada],
            }
        );
        assert_eq!(reorder.updated_at, Some(clock().0));
        assert_eq!(authorizer.asked(), [LIST_FEATURES.on(ALL_FEATURES)]);
    }

    #[tokio::test]
    async fn says_which_features_stay_and_which_are_on_for_everyone_or_for_no_one() {
        let store = InMemoryFeatureStore::default();
        // Set before the module said that it is all or nothing.
        let to_some = Rollout::new(false, 100, [Uuid::now_v7()]).unwrap();
        set(&store, SLACK.name(), to_some).await;
        let list = list(&Arc::new(FakeAuthorizer::allow_all()), &store);

        let features = list.execute(&Actor::system()).await.unwrap();

        let says = |feature: &FeatureView| (feature.lasting, feature.all_or_nothing);
        assert_eq!(
            features.iter().map(says).collect::<Vec<_>>(),
            [(false, false), (true, true), (false, false)]
        );
        let slack = &features[1];
        assert_eq!(slack.rollout, RolloutView::default(), "it is off");
        assert_eq!(slack.updated_at, Some(clock().0), "but was set");
    }

    #[tokio::test]
    async fn refuses_callers_no_policy_allows() {
        let authorizer = Arc::new(FakeAuthorizer::deny_all());
        let list = list(&authorizer, &InMemoryFeatureStore::default());

        let user = list
            .execute(&Actor::user(Uuid::now_v7()))
            .await
            .unwrap_err();
        let anonymous = list.execute(&Actor::anonymous()).await.unwrap_err();

        assert_eq!(user.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
