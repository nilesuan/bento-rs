use std::sync::Arc;

use access_domain::{
    RoleRepository,
    authorization::{ALL_ROLES, LIST_ROLES},
};
use kernel::{Actor, AppError, Authorizer};

use crate::RoleView;

/// Lists every role, by name, with its policies. Needs `access:ListRoles`
/// on `urn:bento::access:role/*`.
#[derive(Clone)]
pub struct ListRoles {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
}

impl ListRoles {
    pub fn new(authorizer: Arc<dyn Authorizer>, roles: Arc<dyn RoleRepository>) -> Self {
        Self { authorizer, roles }
    }

    pub async fn execute(&self, actor: &Actor) -> Result<Vec<RoleView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_ROLES.on(ALL_ROLES))
            .await?;
        let roles = self.roles.list().await?;
        Ok(roles.iter().map(RoleView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::{Role, RoleName};

    use crate::{RoleView, testing::Harness};

    #[tokio::test]
    async fn admins_see_the_roles_and_their_policies() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;

        let roles = harness.use_cases.list_roles.execute(&admin).await.unwrap();
        let denied = harness
            .use_cases
            .list_roles
            .execute(&harness.user_with(&[]).await)
            .await
            .unwrap_err();

        let names: Vec<&str> = roles.iter().map(|role| role.name.as_str()).collect();
        assert_eq!(
            names,
            ["admin", "anonymous", "authenticated", "service", "support"]
        );
        assert_eq!(
            roles[0],
            RoleView {
                // A built-in role's id comes from its name.
                id: Role::built_in(RoleName::parse("admin").unwrap(), "", 1)
                    .id()
                    .as_uuid(),
                name: "admin".to_owned(),
                description: "Administrators: everything, through AdministratorAccess.".to_owned(),
                built_in: true,
                policies: vec!["AdministratorAccess".to_owned()],
            }
        );
        assert_eq!(denied.code(), "authorization.denied");
    }
}
