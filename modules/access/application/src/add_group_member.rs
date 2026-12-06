use std::sync::Arc;

use access_domain::{
    AccessError, GroupName, GroupRepository, KnownPrincipals,
    authorization::{self, ADD_GROUP_MEMBER},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

use crate::lookup::existing_group;

/// Adds a user or a service account to a group, by its id. From its next
/// request, it holds the group's roles, and the group's policies apply to
/// it. Adding it twice changes nothing.
///
/// Needs `access:AddGroupMember` on `urn:bento::access:group/<name>`. Whoever may add
/// members to a group hands out everything the group holds: keep that to
/// those who may give its roles and policies themselves.
#[derive(Clone)]
pub struct AddGroupMember {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    principals: Arc<dyn KnownPrincipals>,
    clock: Arc<dyn Clock>,
}

impl AddGroupMember {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        groups: Arc<dyn GroupRepository>,
        principals: Arc<dyn KnownPrincipals>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            groups,
            principals,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        group: &str,
        member_id: Uuid,
    ) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &ADD_GROUP_MEMBER.on(authorization::group(group)))
            .await?;
        let group = GroupName::parse(group)?;
        existing_group(self.groups.as_ref(), &group).await?;
        if self.principals.find(member_id).await?.is_none() {
            return Err(AccessError::UnknownPrincipal.into());
        }
        let change = Change::new(
            actor,
            ADD_GROUP_MEMBER,
            authorization::group(group.as_str()),
            self.clock.now(),
        )
        .principal(member_id);
        if self.groups.add_member(&group, member_id, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn adds_a_known_user_to_a_group_that_exists() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &["support"], &[]).await;
        let ada = harness.user_with(&[]).await;
        let ada_id = ada.user_id().unwrap();
        let add = |group, user| {
            harness
                .use_cases
                .add_group_member
                .execute(&admin, group, user)
        };

        add("ops", ada_id).await.unwrap();
        add("ops", ada_id).await.unwrap();

        assert_eq!(harness.roles_of(&ada).await, ["authenticated", "support"]);
        for (group, user, code) in [
            ("nobody", ada_id, "access.unknown_group"),
            ("ops", Uuid::now_v7(), "access.unknown_principal"),
            ("Ops", ada_id, "access.invalid_group_name"),
        ] {
            assert_eq!(add(group, user).await.unwrap_err().code(), code, "{group}");
        }
        let denied = harness
            .use_cases
            .add_group_member
            .execute(&ada, "ops", ada_id)
            .await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }

    #[tokio::test]
    async fn service_accounts_join_groups_too() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("robots", &["support"], &[]).await;
        let robot = harness.service_account_with(&[]).await;

        harness
            .use_cases
            .add_group_member
            .execute(&admin, "robots", robot.service_account_id().unwrap())
            .await
            .unwrap();

        assert_eq!(harness.roles_of(&robot).await, ["service", "support"]);
    }
}
