use async_trait::async_trait;
use kernel::AppError;

use crate::FeatureState;

/// Where rollouts are kept: a feature has a state once an admin has set its
/// rollout, and a feature with none is off. Implemented in
/// `features-infrastructure` (Postgres and in-memory); every implementation
/// must behave the same.
#[async_trait]
pub trait FeatureStore: Send + Sync {
    /// The state of the feature named `name`, if its rollout was ever set.
    async fn find(&self, name: &str) -> Result<Option<FeatureState>, AppError>;

    /// Every stored state, by name.
    async fn list(&self) -> Result<Vec<FeatureState>, AppError>;

    /// Inserts the state, or replaces the one with its name.
    async fn save(&self, state: &FeatureState) -> Result<(), AppError>;
}
