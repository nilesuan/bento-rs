use std::sync::Arc;

use access_domain::{
    GroupName, GroupRepository,
    authorization::{self, REMOVE_GROUP_MEMBER},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

use crate::lookup::existing_group;

/// Takes a user or a service account out of a group, by its id. From its
/// next request, it no longer holds the group's roles, and the group's
/// policies no longer apply to it. Removing a principal that is not a
/// member changes nothing. Needs `access:RemoveGroupMember` on
/// `urn:bento::access:group/<name>`.
#[derive(Clone)]
pub struct RemoveGroupMember {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    clock: Arc<dyn Clock>,
}

impl RemoveGroupMember {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        groups: Arc<dyn GroupRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            groups,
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
            .authorize(actor, &REMOVE_GROUP_MEMBER.on(authorization::group(group)))
            .await?;
        let group = GroupName::parse(group)?;
        existing_group(self.groups.as_ref(), &group).await?;
        let change = Change::new(
            actor,
            REMOVE_GROUP_MEMBER,
            authorization::group(group.as_str()),
            self.clock.now(),
        )
        .principal(member_id);
        if self
            .groups
            .remove_member(&group, member_id, &change)
            .await?
        {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn a_removed_member_loses_what_the_group_gave() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &["support"], &[]).await;
        let ada = harness.member_of(&["ops"]).await;
        let remove = |group| {
            harness
                .use_cases
                .remove_group_member
                .execute(&admin, group, ada.user_id().unwrap())
        };

        remove("ops").await.unwrap();
        remove("ops").await.unwrap();

        assert_eq!(harness.roles_of(&ada).await, ["authenticated"]);
        assert_eq!(
            remove("nobody").await.unwrap_err().code(),
            "access.unknown_group"
        );
    }
}
