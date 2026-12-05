use std::sync::Arc;

use access_domain::{
    AccessError, GroupName, GroupRepository, RoleName, RoleRepository,
    authorization::{self, ASSIGN_ROLE, GROUP_NAME},
};
use kernel::{Actor, AppError, Authorizer, Clock};

use crate::lookup::{existing_group, existing_role};

/// Gives a group a role: its members hold it from their next request.
/// Giving it twice changes nothing.
///
/// Needs `access:AssignRole` on `urn:bento::access:role/<role>`, as giving the role to
/// one user does. The request carries `access:GroupName`, so a policy can
/// tell the two apart.
#[derive(Clone)]
pub struct AssignGroupRole {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    roles: Arc<dyn RoleRepository>,
    clock: Arc<dyn Clock>,
}

impl AssignGroupRole {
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
        let request = ASSIGN_ROLE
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
        self.groups
            .assign_role(&group, &role, self.clock.now())
            .await
    }
}

#[cfg(test)]
mod tests {
    use access_domain::Principal;
    use serde_json::json;

    use crate::testing::Harness;

    #[tokio::test]
    async fn gives_a_group_a_role_its_members_then_hold() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &[], &[]).await;
        let ada = harness.member_of(&["ops"]).await;
        let assign = |group, role| {
            harness
                .use_cases
                .assign_group_role
                .execute(&admin, group, role)
        };

        assign("ops", "support").await.unwrap();
        assign("ops", "support").await.unwrap();

        assert_eq!(harness.roles_of(&ada).await, ["authenticated", "support"]);
        for (group, role, code) in [
            ("nobody", "support", "access.unknown_group"),
            ("ops", "wizard", "access.unknown_role"),
            ("ops", "authenticated", "access.implicit_role"),
        ] {
            assert_eq!(
                assign(group, role).await.unwrap_err().code(),
                code,
                "{role}"
            );
        }
    }

    #[tokio::test]
    async fn a_policy_may_keep_someone_to_giving_roles_to_users() {
        let harness = Harness::new().await;
        harness
            .put_policy(
                "GiveSupportToPeople",
                json!({ "Statement": {
                    "Effect": "Allow",
                    "Action": "access:AssignRole",
                    "Resource": "urn:bento::access:role/support",
                    "Condition": { "Null": { "access:GroupName": "true" } }
                } }),
            )
            .await;
        harness.group("ops", &[], &[]).await;
        let lead = harness.user_with(&[]).await;
        harness.attach_to_user(&lead, "GiveSupportToPeople").await;
        let ada = harness.user_with(&[]).await.user_id().unwrap();

        harness
            .use_cases
            .assign_role
            .execute(&lead, Principal::User(ada), "support")
            .await
            .unwrap();
        let to_group = harness
            .use_cases
            .assign_group_role
            .execute(&lead, "ops", "support")
            .await;
        assert_eq!(to_group.unwrap_err().code(), "authorization.denied");
    }
}
