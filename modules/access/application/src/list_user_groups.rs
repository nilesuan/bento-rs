use std::sync::Arc;

use access_domain::{GroupRepository, KnownPrincipals, Principal, authorization::LIST_USER_GROUPS};
use kernel::{Actor, AppError, Authorizer};

use crate::GroupView;
use crate::lookup::known_principal;

/// The groups a user or a service account is a member of, by name, with
/// their roles and policies. Needs `access:ListUserGroups` on the principal,
/// `urn:bento::users:user/<id>` or `urn:bento::identity:service-account/<id>`: the built-in
/// `AccessSelfService` policy lets every user list their own.
#[derive(Clone)]
pub struct ListUserGroups {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    principals: Arc<dyn KnownPrincipals>,
}

impl ListUserGroups {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        groups: Arc<dyn GroupRepository>,
        principals: Arc<dyn KnownPrincipals>,
    ) -> Self {
        Self {
            authorizer,
            groups,
            principals,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        principal: Principal,
    ) -> Result<Vec<GroupView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_USER_GROUPS.on(principal.resource()))
            .await?;
        known_principal(self.principals.as_ref(), principal).await?;
        let groups = self.groups.groups_of(principal.id()).await?;
        Ok(groups.iter().map(GroupView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::Principal;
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
        let list = |actor| {
            harness
                .use_cases
                .list_user_groups
                .execute(actor, Principal::User(ada_id))
        };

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
