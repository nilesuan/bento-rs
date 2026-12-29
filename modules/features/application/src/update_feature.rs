use std::sync::Arc;

use features_domain::{
    FeatureCatalog, FeatureError, FeatureState, FeatureStore, Rollout,
    authorization::{self, UPDATE_FEATURE},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock, Timestamp};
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
    /// When the rollout that the caller decided this on was set, as the
    /// version it read says ([`RolloutVersion`](crate::RolloutVersion)):
    /// then the change is saved only while the rollout is still the one
    /// set then. `None` replaces whatever is set.
    pub expected_updated_at: Option<Timestamp>,
}

/// Sets who a feature is on for, replacing what it was: an empty input
/// turns it off for everyone. One that is on for everyone or for no one
/// takes nothing in between (`Feature::all_or_nothing`). Needs
/// `features:UpdateFeature` on `urn:bento::features:feature/<name>`. It
/// applies from the next request. A record of who set it, and when, is saved
/// with it (ADR 0049), and logged.
///
/// Given `expected_updated_at`, when the rollout that the caller read was
/// set, it fails with `features.changed_concurrently` (409), and changes
/// nothing, once the rollout has been set again since, by an admin or by
/// the erasure of a deleted user: saving would undo that. It does not try
/// again: the caller decided on what it read, so it reads again and
/// decides again (ADR 0083).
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
        let resource = authorization::feature(name);
        self.authorizer
            .authorize(actor, &UPDATE_FEATURE.on(resource.clone()))
            .await?;
        let feature = self
            .catalog
            .find(name)
            .ok_or(FeatureError::UnknownFeature)?;
        let rollout = Rollout::new(input.everyone, input.percent, input.users)?;
        rollout.check_for(feature)?;
        let now = self.clock.now();
        let state = FeatureState {
            name: feature.name().to_owned(),
            rollout,
            updated_at: now,
            updated_by: actor.principal_id(),
        };
        let change = Change::new(actor, UPDATE_FEATURE, resource, now);
        self.store
            .save(&state, input.expected_updated_at, &change)
            .await?;
        change.trace();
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
    use features_domain::ChangeLog;
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::{
        Author, ChangeFilter, ErasedUser, FixedClock, PageRequest, TimeDelta, UserEraser,
        testing::{FakeAuthorizer, TracedChanges},
    };

    use super::*;
    use crate::{
        RemoveFromRollouts, RolloutView,
        testing::{REORDER, SLACK, catalog, clock, set},
    };

    /// The records of changes in `store`, the newest first.
    async fn records(store: &InMemoryFeatureStore) -> Vec<Change> {
        ChangeLog::list(
            store,
            &ChangeFilter::default(),
            PageRequest::first(100).unwrap(),
        )
        .await
        .unwrap()
        .into_items()
    }

    fn update(authorizer: &Arc<FakeAuthorizer>, store: &InMemoryFeatureStore) -> UpdateFeature {
        UpdateFeature::new(
            authorizer.clone(),
            Arc::new(store.clone()),
            catalog(),
            Arc::new(clock()),
        )
    }

    /// The use case, run `minutes` after `testing::set` sets a rollout.
    fn update_later(store: &InMemoryFeatureStore, minutes: i64) -> UpdateFeature {
        UpdateFeature::new(
            Arc::new(FakeAuthorizer::allow_all()),
            Arc::new(store.clone()),
            catalog(),
            Arc::new(FixedClock(clock().0 + TimeDelta::minutes(minutes))),
        )
    }

    /// The rollout of `REORDER` that is stored.
    async fn stored(store: &InMemoryFeatureStore) -> FeatureState {
        store.find(REORDER.name()).await.unwrap().unwrap()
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
            expected_updated_at: None,
        };
        let traced = TracedChanges::start();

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
        let [record] = records(&store).await.try_into().expect("one record");
        assert_eq!(
            (
                record.by,
                record.action.as_str(),
                record.resource.as_str(),
                record.at,
                record.related,
                record.principal,
            ),
            (
                Author::User(admin),
                "features:UpdateFeature",
                "urn:bento::features:feature/orders:Reorder",
                clock().0,
                None,
                None,
            ),
            "who set it, on what, and when; a rollout names no principal"
        );
        assert_eq!(traced.actions(), ["features:UpdateFeature"], "and logged");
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
        assert_eq!(stored.rollout, Rollout::off());
        let by: Vec<Author> = records(&store)
            .await
            .into_iter()
            .map(|record| record.by)
            .collect();
        assert_eq!(by, [Author::System, Author::System], "each setting");
    }

    #[tokio::test]
    async fn refuses_unknown_features_and_impossible_rollouts() {
        let store = InMemoryFeatureStore::default();
        let update = update(&Arc::new(FakeAuthorizer::allow_all()), &store);
        // With a version of a rollout that is not stored, which saving
        // would refuse: these are refused first.
        let everyone = UpdateFeatureInput {
            everyone: true,
            expected_updated_at: Some(clock().0),
            ..UpdateFeatureInput::default()
        };
        let too_many = UpdateFeatureInput {
            percent: 101,
            expected_updated_at: Some(clock().0),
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
        assert!(FeatureStore::list(&store).await.unwrap().is_empty());
        assert!(records(&store).await.is_empty(), "nothing was set");
    }

    #[tokio::test]
    async fn refuses_a_rollout_to_some_users_for_a_feature_that_is_all_or_nothing() {
        let store = InMemoryFeatureStore::default();
        let update = update(&Arc::new(FakeAuthorizer::allow_all()), &store);
        let everyone = UpdateFeatureInput {
            everyone: true,
            ..UpdateFeatureInput::default()
        };
        update
            .execute(&Actor::system(), SLACK.name(), everyone.clone())
            .await
            .unwrap();
        let set = store.find(SLACK.name()).await.unwrap();

        for some in [
            UpdateFeatureInput {
                percent: 100,
                ..UpdateFeatureInput::default()
            },
            UpdateFeatureInput {
                users: vec![Uuid::now_v7()],
                ..everyone
            },
        ] {
            let refused = update.execute(&Actor::system(), SLACK.name(), some).await;
            assert_eq!(refused.unwrap_err().code(), "features.all_or_nothing");
        }

        assert_eq!(store.find(SLACK.name()).await.unwrap(), set);
        assert_eq!(records(&store).await.len(), 1, "of turning it on");
    }

    #[tokio::test]
    async fn refuses_callers_no_policy_allows() {
        let store = InMemoryFeatureStore::default();
        let update = update(&Arc::new(FakeAuthorizer::deny_all()), &store);

        let stale = UpdateFeatureInput {
            expected_updated_at: Some(clock().0),
            ..UpdateFeatureInput::default()
        };

        let user = update
            .execute(&Actor::user(Uuid::now_v7()), REORDER.name(), stale)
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
        assert!(FeatureStore::list(&store).await.unwrap().is_empty());
        assert!(records(&store).await.is_empty(), "nothing was set");
    }

    #[tokio::test]
    async fn a_change_decided_on_the_stored_rollout_is_saved_and_recorded() {
        let store = InMemoryFeatureStore::default();
        let (admin, ada) = (Uuid::now_v7(), Uuid::now_v7());
        set(
            &store,
            REORDER.name(),
            Rollout::new(false, 0, [ada]).unwrap(),
        )
        .await;
        let read = stored(&store).await;
        let input = UpdateFeatureInput {
            everyone: true,
            expected_updated_at: Some(read.updated_at),
            ..UpdateFeatureInput::default()
        };

        let view = update_later(&store, 1)
            .execute(&Actor::user(admin), REORDER.name(), input)
            .await
            .unwrap();

        let later = clock().0 + TimeDelta::minutes(1);
        assert_eq!(view.updated_at, Some(later));
        assert_eq!(
            stored(&store).await,
            FeatureState {
                name: REORDER.name().to_owned(),
                rollout: Rollout::new(true, 0, []).unwrap(),
                updated_at: later,
                updated_by: Some(admin),
            }
        );
        let by: Vec<Author> = records(&store)
            .await
            .into_iter()
            .map(|record| record.by)
            .collect();
        assert_eq!(by.len(), 2, "the first setting, then this one");
        assert_eq!(by.first(), Some(&Author::User(admin)));
    }

    #[tokio::test]
    async fn a_change_decided_on_a_rollout_set_again_since_changes_nothing() {
        let store = InMemoryFeatureStore::default();
        set(&store, REORDER.name(), Rollout::new(false, 10, []).unwrap()).await;
        let read = stored(&store).await;
        // Another admin, who read it too, saves a change first.
        let first = UpdateFeatureInput {
            percent: 20,
            expected_updated_at: Some(read.updated_at),
            ..UpdateFeatureInput::default()
        };
        update_later(&store, 1)
            .execute(&Actor::user(Uuid::now_v7()), REORDER.name(), first)
            .await
            .unwrap();
        let (kept, kept_records) = (stored(&store).await, records(&store).await);
        let stale = UpdateFeatureInput {
            everyone: true,
            expected_updated_at: Some(read.updated_at),
            ..UpdateFeatureInput::default()
        };
        let traced = TracedChanges::start();

        let err = update_later(&store, 2)
            .execute(&Actor::user(Uuid::now_v7()), REORDER.name(), stale)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "features.changed_concurrently");
        assert_eq!(stored(&store).await, kept, "the first change stays");
        assert_eq!(kept.rollout.percent(), 20);
        assert_eq!(records(&store).await, kept_records, "nothing recorded");
        assert!(traced.actions().is_empty(), "nor logged");
    }

    /// The issue's case: an admin read the rollout while it named Ada, and
    /// saves what they read after the erasure took her out.
    #[tokio::test]
    async fn a_change_decided_before_a_user_was_erased_does_not_name_them_again() {
        let store = InMemoryFeatureStore::default();
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        set(
            &store,
            REORDER.name(),
            Rollout::new(false, 0, [ada, bob]).unwrap(),
        )
        .await;
        let read = stored(&store).await;
        let eraser = RemoveFromRollouts::new(
            Arc::new(store.clone()),
            Arc::new(FixedClock(clock().0 + TimeDelta::minutes(1))),
        );
        eraser
            .erase_user(&ErasedUser {
                id: ada,
                email: "ada@example.com".to_owned(),
                until: clock().0,
                deleted_by: Author::System,
            })
            .await
            .unwrap();
        let erased = stored(&store).await;
        let kept_records = records(&store).await;
        let both = |expected_updated_at| UpdateFeatureInput {
            users: vec![ada, bob],
            expected_updated_at,
            ..UpdateFeatureInput::default()
        };

        let err = update_later(&store, 2)
            .execute(
                &Actor::user(Uuid::now_v7()),
                REORDER.name(),
                both(Some(read.updated_at)),
            )
            .await
            .unwrap_err();

        assert_eq!(err.code(), "features.changed_concurrently");
        assert_eq!(erased.rollout, Rollout::new(false, 0, [bob]).unwrap());
        assert_eq!(stored(&store).await, erased, "she stays out");
        assert_eq!(records(&store).await, kept_records, "nothing recorded");

        // Without the time it read, a change replaces what is set, as
        // before: it names her again.
        let blind = update_later(&store, 3)
            .execute(&Actor::user(Uuid::now_v7()), REORDER.name(), both(None))
            .await
            .unwrap();
        assert!(blind.rollout.users.contains(&ada));
    }
}
