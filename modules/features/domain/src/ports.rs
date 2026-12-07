use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};
use uuid::Uuid;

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

    /// Inserts the state, or replaces the one with its name, and saves
    /// `change`, the record of the action that set it, in the same
    /// transaction (ADR 0049): both are kept, or neither is.
    async fn save(&self, state: &FeatureState, change: &Change) -> Result<(), AppError>;

    /// Takes the user `user_id`, who was deleted, out of every rollout that
    /// names them. Each rollout it changes is then the system's, set `at`;
    /// the others are left as they are. It records nothing: the users
    /// module's record of the deletion says who caused it (ADR 0049).
    async fn forget_user(&self, user_id: Uuid, at: DateTime<Utc>) -> Result<(), AppError>;
}

/// The records of the rollouts that were set (ADR 0049). Read only: nothing
/// changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;
}
