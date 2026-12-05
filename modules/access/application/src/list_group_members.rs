use std::sync::Arc;

use access_domain::{
    GroupName, GroupRepository,
    authorization::{self, LIST_GROUP_MEMBERS},
};
use kernel::{Actor, AppError, Authorizer, Page, PageRequest};

use crate::{MemberView, lookup::existing_group};

/// A group's members, the most recently added first, a page at a time.
/// Needs `access:ListGroupMembers` on `urn:bento::access:group/<name>`.
#[derive(Clone)]
pub struct ListGroupMembers {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
}

impl ListGroupMembers {
    pub fn new(authorizer: Arc<dyn Authorizer>, groups: Arc<dyn GroupRepository>) -> Self {
        Self { authorizer, groups }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        group: &str,
        page: PageRequest,
    ) -> Result<Page<MemberView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_GROUP_MEMBERS.on(authorization::group(group)))
            .await?;
        let group = GroupName::parse(group)?;
        existing_group(self.groups.as_ref(), &group).await?;
        let members = self.groups.members(&group, page).await?;
        Ok(members.map(MemberView::from))
    }
}

#[cfg(test)]
mod tests {
    use kernel::PageRequest;

    use crate::testing::Harness;

    #[tokio::test]
    async fn lists_the_members_of_a_group_that_exists() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &[], &[]).await;
        let ada = harness.member_of(&["ops"]).await;
        let list = |group| {
            harness
                .use_cases
                .list_group_members
                .execute(&admin, group, PageRequest::default())
        };

        let members = list("ops").await.unwrap();

        let ids: Vec<_> = members.items().iter().map(|member| member.id).collect();
        assert_eq!(ids, [ada.user_id().unwrap()]);
        assert_eq!(
            list("nobody").await.unwrap_err().code(),
            "access.unknown_group"
        );
        let denied = harness
            .use_cases
            .list_group_members
            .execute(&ada, "ops", PageRequest::default())
            .await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }
}
