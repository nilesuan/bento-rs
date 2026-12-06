use std::sync::Arc;

use access_domain::{
    Group, GroupName, GroupRepository,
    authorization::{self, PUT_GROUP},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::GroupView;

/// Creates a group, or changes the description of an existing one. Needs
/// `access:PutGroup` on `urn:bento::access:group/<name>`. A new group has no members,
/// roles or policies.
#[derive(Clone)]
pub struct PutGroup {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    clock: Arc<dyn Clock>,
}

impl PutGroup {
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
        name: &str,
        description: &str,
    ) -> Result<GroupView, AppError> {
        self.authorizer
            .authorize(actor, &PUT_GROUP.on(authorization::group(name)))
            .await?;
        let name = GroupName::parse(name)?;
        let group = match self.groups.find(&name).await? {
            Some(mut group) => {
                group.describe(description)?;
                group
            }
            None => Group::create(name.clone(), description)?,
        };
        let change = Change::new(
            actor,
            PUT_GROUP,
            authorization::group(name.as_str()),
            self.clock.now(),
        );
        self.groups.save(&group, &change).await?;
        change.trace();
        Ok(GroupView::from(&group))
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn creates_a_group_then_changes_only_its_description() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let put = |name, description| {
            harness
                .use_cases
                .put_group
                .execute(&admin, name, description)
        };

        put("ops", "Operations.").await.unwrap();
        harness.group("ops", &["support"], &[]).await;
        let changed = put("ops", "Run things.").await.unwrap();

        assert_eq!(changed.description, "Run things.");
        assert_eq!(changed.roles, ["support"], "its roles stay");
        assert_eq!(
            put("On-Call", "").await.unwrap_err().code(),
            "access.invalid_group_name"
        );
        let ada = harness.user_with(&[]).await;
        let denied = harness.use_cases.put_group.execute(&ada, "mine", "").await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }
}
