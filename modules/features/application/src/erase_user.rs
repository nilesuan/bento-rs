use std::sync::Arc;

use async_trait::async_trait;
use features_domain::FeatureStore;
use kernel::{AppError, Clock, ErasedUser, UserEraser};

/// The features module's [`UserEraser`]: takes a deleted user out of every
/// rollout that names them, as the system. A rollout's share of users
/// names no one, so it needs nothing.
///
/// A rollout that a deleted admin set last still says so (`updated_by`),
/// unless erasing someone changed it since: it records what an admin did,
/// and names an account that no longer exists.
#[derive(Clone)]
pub struct RemoveFromRollouts {
    store: Arc<dyn FeatureStore>,
    clock: Arc<dyn Clock>,
}

impl RemoveFromRollouts {
    pub fn new(store: Arc<dyn FeatureStore>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }
}

#[async_trait]
impl UserEraser for RemoveFromRollouts {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.store.forget_user(user.id, self.clock.now()).await
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use features_domain::{FeatureState, Rollout};
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::FixedClock;
    use uuid::Uuid;

    use super::*;
    use crate::testing::{REORDER, clock, set};

    #[tokio::test]
    async fn takes_the_user_out_of_every_rollout_as_the_system() {
        let store = Arc::new(InMemoryFeatureStore::default());
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        set(
            &store,
            REORDER.name(),
            Rollout::new(false, 0, [ada, bob]).unwrap(),
        )
        .await;
        let later = clock().0 + TimeDelta::hours(1);
        let eraser = RemoveFromRollouts::new(store.clone(), Arc::new(FixedClock(later)));
        let user = ErasedUser {
            id: ada,
            email: "ada@example.com".to_owned(),
            until: kernel::Clock::now(&kernel::SystemClock),
            deleted_by: kernel::Author::System,
        };

        eraser.erase_user(&user).await.unwrap();
        eraser.erase_user(&user).await.unwrap();

        assert_eq!(
            store.find(REORDER.name()).await.unwrap(),
            Some(FeatureState {
                name: REORDER.name().to_owned(),
                rollout: Rollout::new(false, 0, [bob]).unwrap(),
                updated_at: later,
                updated_by: None,
            })
        );
    }
}
