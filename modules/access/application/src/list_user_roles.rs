use std::sync::Arc;

use access_domain::{
    RoleRepository,
    authorization::{self, LIST_USER_ROLES},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::RoleView;

/// The roles a user was given, by name; `authenticated`, which every
/// signed-in user holds, is not listed. Needs `access:ListUserRoles` on
/// `users:user/<id>`: the built-in `AccessSelfService` policy lets every
/// user list their own.
#[derive(Clone)]
pub struct ListUserRoles {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
}

impl ListUserRoles {
    pub fn new(authorizer: Arc<dyn Authorizer>, roles: Arc<dyn RoleRepository>) -> Self {
        Self { authorizer, roles }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid) -> Result<Vec<RoleView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_USER_ROLES.on(authorization::user(user_id)))
            .await?;
        let roles = self.roles.roles_of(user_id).await?;
        Ok(roles.iter().map(RoleView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use kernel::Actor;

    use crate::testing::Harness;

    #[tokio::test]
    async fn users_list_their_own_roles_and_admins_anyones() {
        let harness = Harness::new().await;
        let ada = harness.user_with(&["support"]).await;
        let ada_id = ada.user_id().unwrap();
        let bob = harness.user_with(&[]).await;
        let admin = harness.user_with(&["admin"]).await;
        let list = |actor| harness.use_cases.list_user_roles.execute(actor, ada_id);

        let own: Vec<String> = list(&ada)
            .await
            .unwrap()
            .into_iter()
            .map(|role| role.name)
            .collect();
        assert_eq!(own, ["support"]);
        assert_eq!(list(&admin).await.unwrap().len(), 1);
        assert_eq!(list(&bob).await.unwrap_err().code(), "authorization.denied");
        assert_eq!(
            list(&Actor::anonymous()).await.unwrap_err().code(),
            "authentication.required"
        );
    }
}
