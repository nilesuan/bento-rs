use std::sync::Arc;

use access_contracts::AccessGrants;
use access_domain::GrantRepository;
use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

/// The access module's [`AccessGrants`] contract, over its store.
pub struct AccessGrantsService {
    grants: Arc<dyn GrantRepository>,
}

impl AccessGrantsService {
    pub fn new(grants: Arc<dyn GrantRepository>) -> Self {
        Self { grants }
    }
}

#[async_trait]
impl AccessGrants for AccessGrantsService {
    async fn forget_principal(&self, id: Uuid) -> Result<(), AppError> {
        self.grants.forget(id).await
    }
}

#[cfg(test)]
mod tests {
    use access_contracts::AccessGrants;
    use access_domain::Principal;
    use kernel::Actor;

    use super::*;
    use crate::testing::Harness;

    #[tokio::test]
    async fn a_forgotten_principal_holds_only_its_implicit_role() {
        let harness = Harness::new().await;
        harness.group("robots", &["support"], &[]).await;
        let robot = harness.service_account_with(&["admin"]).await;
        let id = robot.service_account_id().unwrap();
        harness
            .use_cases
            .add_group_member
            .execute(&Actor::system(), "robots", id)
            .await
            .unwrap();
        harness.attach_to_user(&robot, "AccessReadOnlyAccess").await;
        let grants = AccessGrantsService::new(Arc::new(harness.store.clone()));

        grants.forget_principal(id).await.unwrap();

        assert_eq!(harness.roles_of(&robot).await, ["service"]);
        let own = harness
            .use_cases
            .list_user_policies
            .execute(&Actor::system(), Principal::ServiceAccount(id))
            .await
            .unwrap();
        assert!(own.is_empty());
    }
}
