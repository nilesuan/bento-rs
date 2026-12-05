use std::sync::Arc;

use access_domain::{
    AccessError, GroupName, GroupRepository, KnownUsers,
    authorization::{self, ADD_GROUP_MEMBER},
};
use kernel::{Actor, AppError, Authorizer, Clock};
use uuid::Uuid;

use crate::lookup::existing_group;

/// Adds a user to a group. From their next request, they hold the group's
/// roles, and its policies apply to them. Adding them twice changes
/// nothing.
///
/// Needs `access:AddGroupMember` on `access:group/<name>`. Whoever may add
/// members to a group hands out everything the group holds: keep that to
/// those who may give its roles and policies themselves.
#[derive(Clone)]
pub struct AddGroupMember {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    users: Arc<dyn KnownUsers>,
    clock: Arc<dyn Clock>,
}

impl AddGroupMember {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        groups: Arc<dyn GroupRepository>,
        users: Arc<dyn KnownUsers>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            groups,
            users,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, group: &str, user_id: Uuid) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &ADD_GROUP_MEMBER.on(authorization::group(group)))
            .await?;
        let group = GroupName::parse(group)?;
        existing_group(self.groups.as_ref(), &group).await?;
        if !self.users.exists(user_id).await? {
            return Err(AccessError::UnknownUser.into());
        }
        self.groups
            .add_member(&group, user_id, self.clock.now())
            .await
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
            ("ops", Uuid::now_v7(), "access.unknown_user"),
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
}
