use std::sync::Arc;

use access_domain::{
    AccessError, Principal, RoleName, RoleRepository,
    authorization::{self, REVOKE_ROLE},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::existing_role;

/// Takes a role away from a user or a service account; its next request no
/// longer has what the role's policies allow. Taking away a role the
/// principal lacks changes nothing.
/// Needs `access:RevokeRole` on `urn:bento::access:role/<role>`.
#[derive(Clone)]
pub struct RevokeRole {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    clock: Arc<dyn Clock>,
}

impl RevokeRole {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        roles: Arc<dyn RoleRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            roles,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        principal: Principal,
        role: &str,
    ) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &REVOKE_ROLE.on(authorization::role(role)))
            .await?;
        let role = RoleName::parse(role)?;
        if role.is_implicit() {
            return Err(AccessError::ImplicitRole.into());
        }
        existing_role(self.roles.as_ref(), &role).await?;
        let change = Change::new(
            actor,
            REVOKE_ROLE,
            authorization::role(role.as_str()),
            self.clock.now(),
        )
        .principal(principal.id());
        if self.roles.revoke(principal.id(), &role, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::{Principal, RoleRepository};

    use crate::testing::Harness;

    #[tokio::test]
    async fn takes_a_role_away_once() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&["support"]).await.user_id().unwrap();
        let revoke = |role| {
            harness
                .use_cases
                .revoke_role
                .execute(&admin, Principal::User(ada), role)
        };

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
