use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError, RwLock},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use features_domain::{FeatureState, FeatureStore};
use kernel::AppError;
use uuid::Uuid;

/// [`FeatureStore`] kept in memory, for tests and for running the server
/// without a database. Behaves like [`PgFeatureStore`](crate::PgFeatureStore).
#[derive(Debug, Clone, Default)]
pub struct InMemoryFeatureStore {
    /// By feature name.
    states: Arc<RwLock<BTreeMap<String, FeatureState>>>,
}

#[async_trait]
impl FeatureStore for InMemoryFeatureStore {
    async fn find(&self, name: &str) -> Result<Option<FeatureState>, AppError> {
        let states = self.states.read().unwrap_or_else(PoisonError::into_inner);
        Ok(states.get(name).cloned())
    }

    async fn list(&self) -> Result<Vec<FeatureState>, AppError> {
        let states = self.states.read().unwrap_or_else(PoisonError::into_inner);
        Ok(states.values().cloned().collect())
    }

    async fn save(&self, state: &FeatureState) -> Result<(), AppError> {
        let mut states = self.states.write().unwrap_or_else(PoisonError::into_inner);
        states.insert(state.name.clone(), state.clone());
        Ok(())
    }

    async fn forget_user(&self, user_id: Uuid, at: DateTime<Utc>) -> Result<(), AppError> {
        let mut states = self.states.write().unwrap_or_else(PoisonError::into_inner);
        for state in states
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
