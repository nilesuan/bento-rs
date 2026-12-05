use std::sync::Arc;

use access_domain::{KnownPrincipals, Principal, RoleRepository, authorization::LIST_USER_ROLES};
use kernel::{Actor, AppError, Authorizer};

use crate::RoleView;
use crate::lookup::known_principal;

/// The roles a user or a service account was given, by name, without the
/// implicit ones. Needs `access:ListUserRoles` on the principal,
/// `urn:bento::users:user/<id>` or `urn:bento::identity:service-account/<id>`: the built-in
/// `AccessSelfService` policy lets every user list their own.
#[derive(Clone)]
pub struct ListUserRoles {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    principals: Arc<dyn KnownPrincipals>,
}

impl ListUserRoles {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        roles: Arc<dyn RoleRepository>,
        principals: Arc<dyn KnownPrincipals>,
    ) -> Self {
        Self {
            authorizer,
            roles,
            principals,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        principal: Principal,
    ) -> Result<Vec<RoleView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_USER_ROLES.on(principal.resource()))
            .await?;
        known_principal(self.principals.as_ref(), principal).await?;
        let roles = self.roles.roles_of(principal.id()).await?;
        Ok(roles.iter().map(RoleView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::Principal;
    use kernel::Actor;

    use crate::testing::Harness;

    #[tokio::test]
    async fn users_list_their_own_roles_and_admins_anyones() {
        let harness = Harness::new().await;
        let ada = harness.user_with(&["support"]).await;
        let ada_id = ada.user_id().unwrap();
        let bob = harness.user_with(&[]).await;
        let admin = harness.user_with(&["admin"]).await;
        let list = |actor| {
            harness
                .use_cases
                .list_user_roles
                .execute(actor, Principal::User(ada_id))
        };

        let own: Vec<String> = list(&ada)
            .await
            .unwrap()
            .into_iter()
            .map(|role| role.name)
            .collect();
        assert_eq!(own, ["support"]);
        assert_eq!(list(&admin).await.unwrap().len(), 1);
        assert_eq!(list(&bob).await.unwrap_err().code(), "authorization.denied");
        assert_eq!(
            list(&Actor::anonymous()).await.unwrap_err().code(),
            "authentication.required"
        );
    }
}
