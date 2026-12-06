use std::sync::Arc;

use access_domain::{
    AccessError, GroupName, GroupRepository, RoleName, RoleRepository,
    authorization::{self, GROUP_NAME, REVOKE_GROUP_ROLE},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::{existing_group, existing_role};

/// Takes a role away from a group: its members no longer hold it through
/// the group from their next request. Taking away a role the group lacks
/// changes nothing. Needs `access:RevokeGroupRole` on `urn:bento::access:role/<role>`,
/// with `access:GroupName`.
#[derive(Clone)]
pub struct RevokeGroupRole {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    roles: Arc<dyn RoleRepository>,
    clock: Arc<dyn Clock>,
}

impl RevokeGroupRole {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        groups: Arc<dyn GroupRepository>,
        roles: Arc<dyn RoleRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            groups,
            roles,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, group: &str, role: &str) -> Result<(), AppError> {
        let request = REVOKE_GROUP_ROLE
            .on(authorization::role(role))
            .with(GROUP_NAME, group);
        self.authorizer.authorize(actor, &request).await?;
        let group = GroupName::parse(group)?;
        let role = RoleName::parse(role)?;
        if role.is_implicit() {
            return Err(AccessError::ImplicitRole.into());
        }
        existing_group(self.groups.as_ref(), &group).await?;
        existing_role(self.roles.as_ref(), &role).await?;
        let change = Change::new(
            actor,
            REVOKE_GROUP_ROLE,
            authorization::role(role.as_str()),
            self.clock.now(),
        )
        .related(authorization::group(group.as_str()));
        if self.groups.revoke_role(&group, &role, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn members_lose_a_role_their_group_loses() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &["support"], &[]).await;
        let ada = harness.member_of(&["ops"]).await;
        let revoke = |group, role| {
            harness
                .use_cases
                .revoke_group_role
                .execute(&admin, group, role)
        };

        revoke("ops", "support").await.unwrap();
        revoke("ops", "support").await.unwrap();

        assert_eq!(harness.roles_of(&ada).await, ["authenticated"]);
        assert_eq!(
            revoke("ops", "anonymous").await.unwrap_err().code(),
            "access.implicit_role"
        );
    }
}
