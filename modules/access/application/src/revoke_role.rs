use std::sync::Arc;

use access_domain::{
    AccessError, RoleName, RoleRepository,
    authorization::{self, REVOKE_ROLE},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::lookup::existing_role;

/// Takes a role away from a user; their next request no longer has what
/// its policies allow. Taking away a role the user lacks changes nothing.
/// Needs `access:RevokeRole` on `access:role/<role>`.
#[derive(Clone)]
pub struct RevokeRole {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
}

impl RevokeRole {
    pub fn new(authorizer: Arc<dyn Authorizer>, roles: Arc<dyn RoleRepository>) -> Self {
        Self { authorizer, roles }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid, role: &str) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &REVOKE_ROLE.on(authorization::role(role)))
            .await?;
        let role = RoleName::parse(role)?;
        if role.is_implicit() {
            return Err(AccessError::ImplicitRole.into());
        }
        existing_role(self.roles.as_ref(), &role).await?;
        self.roles.revoke(user_id, &role).await
    }
}

#[cfg(test)]
mod tests {
    use access_domain::RoleRepository;

    use crate::testing::Harness;

    #[tokio::test]
    async fn takes_a_role_away_once() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&["support"]).await.user_id().unwrap();
        let revoke = |role| harness.use_cases.revoke_role.execute(&admin, ada, role);

        revoke("support").await.unwrap();
        revoke("support").await.unwrap();

        assert!(harness.store.roles_of(ada).await.unwrap().is_empty());
        assert_eq!(
            revoke("wizard").await.unwrap_err().code(),
            "access.unknown_role"
        );
        assert_eq!(
            revoke("anonymous").await.unwrap_err().code(),
            "access.implicit_role"
        );
    }
}
