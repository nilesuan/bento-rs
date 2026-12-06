use std::sync::Arc;

use access_contracts::AccessGrants;
use access_domain::GrantRepository;
use async_trait::async_trait;
use kernel::{AppError, ErasedUser, UserEraser};
use uuid::Uuid;

/// The access module's [`AccessGrants`] contract, over its store, and its
/// [`UserEraser`]: a deleted user loses the roles, group memberships and
/// policies they were given, as a deleted service account does. Roles,
/// groups and policies themselves stay, for the others who hold them.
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

#[async_trait]
impl UserEraser for AccessGrantsService {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        self.grants.forget(user.id).await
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

    #[tokio::test]
    async fn an_erased_user_loses_their_roles_groups_and_policies() {
        let harness = Harness::new().await;
        harness.group("ops", &["support"], &[]).await;
        let ada = harness.user_with(&["admin"]).await;
        let bob = harness.user_with(&["admin"]).await;
        let id = ada.user_id().unwrap();
        harness
            .use_cases
            .add_group_member
            .execute(&Actor::system(), "ops", id)
            .await
            .unwrap();
        harness.attach_to_user(&ada, "AccessReadOnlyAccess").await;
        let eraser = AccessGrantsService::new(Arc::new(harness.store.clone()));
        let user = ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            deleted_at: kernel::Clock::now(&kernel::SystemClock),
        };

        eraser.erase_user(&user).await.unwrap();
        eraser.erase_user(&user).await.unwrap();

        assert_eq!(
            harness.roles_of(&ada).await,
            ["authenticated"],
            "neither the role she was given nor her group's"
        );
        assert_eq!(harness.roles_of(&bob).await.len(), 2, "others keep theirs");
        let own = harness
            .use_cases
            .list_user_policies
            .execute(&Actor::system(), Principal::User(id))
            .await
            .unwrap();
        assert!(own.is_empty());
    }
}
