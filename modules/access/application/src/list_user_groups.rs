use std::sync::Arc;

use access_domain::{
    GroupRepository,
    authorization::{self, LIST_USER_GROUPS},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::GroupView;

/// The groups a user is a member of, by name, with their roles and
/// policies. Needs `access:ListUserGroups` on `users:user/<id>`: the
/// built-in `AccessSelfService` policy lets every user list their own.
#[derive(Clone)]
pub struct ListUserGroups {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
}

impl ListUserGroups {
    pub fn new(authorizer: Arc<dyn Authorizer>, groups: Arc<dyn GroupRepository>) -> Self {
        Self { authorizer, groups }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid) -> Result<Vec<GroupView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_USER_GROUPS.on(authorization::user(user_id)))
            .await?;
        let groups = self.groups.groups_of(user_id).await?;
        Ok(groups.iter().map(GroupView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use kernel::Actor;

    use crate::testing::Harness;

    #[tokio::test]
    async fn users_list_their_own_groups_and_admins_anyones() {
        let harness = Harness::new().await;
        harness.group("ops", &["support"], &[]).await;
        harness.group("billing", &[], &[]).await;
        let ada = harness.member_of(&["ops", "billing"]).await;
        let ada_id = ada.user_id().unwrap();
        let bob = harness.user_with(&[]).await;
        let admin = harness.user_with(&["admin"]).await;
        let list = |actor| harness.use_cases.list_user_groups.execute(actor, ada_id);

        let own: Vec<String> = list(&ada)
            .await
            .unwrap()
            .into_iter()
            .map(|group| group.name)
            .collect();

        assert_eq!(own, ["billing", "ops"]);
        assert_eq!(list(&admin).await.unwrap().len(), 2);
        assert_eq!(list(&bob).await.unwrap_err().code(), "authorization.denied");
        assert_eq!(
            list(&Actor::anonymous()).await.unwrap_err().code(),
            "authentication.required"
        );
    }
}
