use std::sync::Arc;

use access_domain::{
    GroupName, GroupRepository,
    authorization::{self, DELETE_GROUP},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::existing_group;

/// Deletes a group: its members no longer hold its roles, and its policies
/// no longer apply to them. The roles and policies themselves stay. Needs
/// `access:DeleteGroup` on `urn:bento::access:group/<name>`.
#[derive(Clone)]
pub struct DeleteGroup {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    clock: Arc<dyn Clock>,
}

impl DeleteGroup {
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

    pub async fn execute(&self, actor: &Actor, name: &str) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &DELETE_GROUP.on(authorization::group(name)))
            .await?;
        let name = GroupName::parse(name)?;
        existing_group(self.groups.as_ref(), &name).await?;
        let change = Change::new(
            actor,
            DELETE_GROUP,
            authorization::group(name.as_str()),
            self.clock.now(),
        );
        if self.groups.delete(&name, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn deletes_a_group_and_what_it_gave_its_members() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &["support"], &[]).await;
        let ada = harness.member_of(&["ops"]).await;
        let delete = || harness.use_cases.delete_group.execute(&admin, "ops");

        delete().await.unwrap();

        assert_eq!(harness.roles_of(&ada).await, ["authenticated"]);
        assert_eq!(delete().await.unwrap_err().code(), "access.unknown_group");
    }
}
