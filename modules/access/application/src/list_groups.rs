use std::sync::Arc;

use access_domain::{
    GroupRepository,
    authorization::{ALL_GROUPS, LIST_GROUPS},
};
use kernel::{Actor, AppError, Authorizer};

use crate::GroupView;

/// Lists every group, by name, with its roles and policies. Its members are
/// paged through by [`ListGroupMembers`](crate::ListGroupMembers). Needs
/// `access:ListGroups` on `urn:bento::access:group/*`.
#[derive(Clone)]
pub struct ListGroups {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
}

impl ListGroups {
    pub fn new(authorizer: Arc<dyn Authorizer>, groups: Arc<dyn GroupRepository>) -> Self {
        Self { authorizer, groups }
    }

    pub async fn execute(&self, actor: &Actor) -> Result<Vec<GroupView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_GROUPS.on(ALL_GROUPS))
            .await?;
        let groups = self.groups.list().await?;
        Ok(groups.iter().map(GroupView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn admins_see_every_group_and_nobody_else_does() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&[]).await;
        harness
            .group("ops", &["support"], &["AccessReadOnlyAccess"])
            .await;

        let groups = harness.use_cases.list_groups.execute(&admin).await.unwrap();

        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "ops");
        assert_eq!(groups[0].roles, ["support"]);
        assert_eq!(groups[0].policies, ["AccessReadOnlyAccess"]);
        let denied = harness.use_cases.list_groups.execute(&ada).await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }
}
