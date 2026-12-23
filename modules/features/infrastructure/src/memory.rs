use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use features_domain::{ChangeLog, FeatureError, FeatureState, FeatureStore};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, Timestamp};
use uuid::Uuid;

/// [`FeatureStore`] and [`ChangeLog`] kept in memory, for tests and for
/// running the server without a database. Behaves like
/// [`PgFeatureStore`](crate::PgFeatureStore).
#[derive(Debug, Clone, Default)]
pub struct InMemoryFeatureStore {
    /// By feature name, and the records of the changes that set them, in
    /// one lock, so that both are saved together.
    state: Arc<RwLock<State>>,
}

#[derive(Debug, Default)]
struct State {
    rollouts: BTreeMap<String, FeatureState>,
    changes: Vec<Change>,
}

#[async_trait]
impl FeatureStore for InMemoryFeatureStore {
    async fn find(&self, name: &str) -> Result<Option<FeatureState>, AppError> {
        let stored = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(stored.rollouts.get(name).cloned())
    }

    async fn list(&self) -> Result<Vec<FeatureState>, AppError> {
        let stored = self.state.read().unwrap_or_else(PoisonError::into_inner);
        Ok(stored.rollouts.values().cloned().collect())
    }

    async fn save(
        &self,
        state: &FeatureState,
        read: Option<Timestamp>,
        change: &Change,
    ) -> Result<(), AppError> {
        // Compared and replaced under one lock, as Postgres does in one
        // statement.
        let mut stored = self.state.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(read) = read {
            // To the microsecond, as Postgres keeps the time.
            let current = stored
                .rollouts
                .get(&state.name)
                .map(|rollout| rollout.updated_at.trunc_subsecs(6));
            if current != Some(read.trunc_subsecs(6)) {
                return Err(FeatureError::ChangedConcurrently.into());
            }
        }
        stored.rollouts.insert(state.name.clone(), state.clone());
        stored.changes.push(change.clone());
        Ok(())
    }

    async fn forget_user(&self, user_id: Uuid, at: Timestamp) -> Result<(), AppError> {
        let mut stored = self.state.write().unwrap_or_else(PoisonError::into_inner);
        for state in stored
            .rollouts
            .values_mut()
            .filter(|state| state.rollout.users().contains(&user_id))
        {
            state.rollout = state.rollout.without(user_id);
            state.updated_at = at;
            state.updated_by = None;
        }
        Ok(())
    }
}

#[async_trait]
impl ChangeLog for InMemoryFeatureStore {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let stored = self.state.read().unwrap_or_else(PoisonError::into_inner);
        let changes = stored
            .changes
            .iter()
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }
}
