use std::sync::Arc;

use features_domain::{
    FeatureCatalog, FeatureError, FeatureState, FeatureStore, Rollout,
    authorization::{self, UPDATE_FEATURE},
};
use kernel::{Actor, AppError, Authorizer, Clock};
use uuid::Uuid;

use crate::FeatureView;

/// Who a feature is to be on for. The default, all empty, is no one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateFeatureInput {
    /// Every caller, signed in or not.
    pub everyone: bool,
    /// This share of signed-in users, from 0 to 100.
    pub percent: u8,
    /// These signed-in users.
    pub users: Vec<Uuid>,
}

/// Sets who a feature is on for, replacing what it was: an empty input
/// turns it off for everyone. Needs `features:UpdateFeature` on
/// `urn:bento::features:feature/<name>`. It applies from the next request, and is
/// logged with who made it.
#[derive(Clone)]
pub struct UpdateFeature {
    authorizer: Arc<dyn Authorizer>,
    store: Arc<dyn FeatureStore>,
    catalog: Arc<FeatureCatalog>,
    clock: Arc<dyn Clock>,
}

impl UpdateFeature {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        store: Arc<dyn FeatureStore>,
        catalog: Arc<FeatureCatalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            store,
            catalog,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        name: &str,
        input: UpdateFeatureInput,
    ) -> Result<FeatureView, AppError> {
        self.authorizer
            .authorize(actor, &UPDATE_FEATURE.on(authorization::feature(name)))
            .await?;
        let feature = self
            .catalog
            .find(name)
            .ok_or(FeatureError::UnknownFeature)?;
        let state = FeatureState {
            name: feature.name().to_owned(),
            rollout: Rollout::new(input.everyone, input.percent, input.users)?,
            updated_at: self.clock.now(),
            updated_by: actor.principal_id(),
        };
        self.store.save(&state).await?;
        tracing::info!(
            feature = feature.name(),
            everyone = state.rollout.everyone(),
            percent = state.rollout.percent(),
            users = state.rollout.users().len(),
            by = ?state.updated_by,
            "feature rollout set"
        );
        Ok(FeatureView::new(feature, Some(&state)))
    }
}

#[cfg(test)]
mod tests {
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::testing::FakeAuthorizer;

    use super::*;
    use crate::{
        RolloutView,
        testing::{REORDER, catalog, clock},
    };

    fn update(authorizer: &Arc<FakeAuthorizer>, store: &InMemoryFeatureStore) -> UpdateFeature {
        UpdateFeature::new(
            authorizer.clone(),
            Arc::new(store.clone()),
            catalog(),
            Arc::new(clock()),
        )
    }

    #[tokio::test]
    async fn sets_who_a_feature_is_on_for_and_records_who_set_it() {
        let store = InMemoryFeatureStore::default();
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let (admin, ada) = (Uuid::now_v7(), Uuid::now_v7());
        let input = UpdateFeatureInput {
            everyone: false,
            percent: 10,
            users: vec![ada, ada],
        };

        let view = update(&authorizer, &store)
            .execute(&Actor::user(admin), "orders:Reorder", input)
            .await
            .unwrap();

        assert_eq!(
            view.rollout,
            RolloutView {
                everyone: false,
                percent: 10,
                users: vec![ada],
            }
        );
        assert_eq!(view.updated_at, Some(clock().0));
        assert_eq!(view.updated_by, Some(admin));
        let stored = store.find("orders:Reorder").await.unwrap().unwrap();
        assert_eq!(stored.rollout.percent(), 10);
        assert_eq!(
            authorizer.asked(),
            [UPDATE_FEATURE.on("urn:bento::features:feature/orders:Reorder")]
        );
    }

    #[tokio::test]
    async fn an_empty_rollout_turns_a_feature_off() {
        let store = InMemoryFeatureStore::default();
        let update = update(&Arc::new(FakeAuthorizer::allow_all()), &store);
        let on = UpdateFeatureInput {
            everyone: true,
            ..UpdateFeatureInput::default()
        };
        update
            .execute(&Actor::system(), REORDER.name(), on)
            .await
            .unwrap();

        let view = update
            .execute(
                &Actor::system(),
                REORDER.name(),
                UpdateFeatureInput::default(),
            )
            .await
            .unwrap();

        assert_eq!(view.rollout, RolloutView::default());
        assert_eq!(view.updated_by, None, "the system has no id");
        let stored = store.find(REORDER.name()).await.unwrap().unwrap();
        assert!(stored.rollout.is_off());
    }

    #[tokio::test]
    async fn refuses_unknown_features_and_impossible_rollouts() {
        let store = InMemoryFeatureStore::default();
        let update = update(&Arc::new(FakeAuthorizer::allow_all()), &store);
        let everyone = UpdateFeatureInput {
            everyone: true,
            ..UpdateFeatureInput::default()
        };
        let too_many = UpdateFeatureInput {
            percent: 101,
            ..UpdateFeatureInput::default()
        };

        let unknown = update
            .execute(&Actor::system(), "orders:reorder", everyone)
            .await
            .unwrap_err();
        let percent = update
            .execute(&Actor::system(), REORDER.name(), too_many)
            .await
            .unwrap_err();

        assert_eq!(unknown.code(), "features.unknown_feature");
        assert_eq!(percent.code(), "features.invalid_percent");
        assert!(store.list().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn refuses_callers_no_policy_allows() {
        let store = InMemoryFeatureStore::default();
        let update = update(&Arc::new(FakeAuthorizer::deny_all()), &store);

        let user = update
            .execute(
                &Actor::user(Uuid::now_v7()),
                REORDER.name(),
                UpdateFeatureInput::default(),
            )
            .await
            .unwrap_err();
        let anonymous = update
            .execute(
                &Actor::anonymous(),
                REORDER.name(),
                UpdateFeatureInput::default(),
            )
            .await
            .unwrap_err();

        assert_eq!(user.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
        assert!(store.list().await.unwrap().is_empty());
    }
}
