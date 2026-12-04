use std::sync::Arc;

use access_domain::{RoleRepository, permissions};
use kernel::{Actor, AppError};
use uuid::Uuid;

use crate::RoleView;

/// Lists every role and what it grants. Needs [`permissions::MANAGE_ROLES`].
#[derive(Clone)]
pub struct ListRoles {
    roles: Arc<dyn RoleRepository>,
}

impl ListRoles {
    pub fn new(roles: Arc<dyn RoleRepository>) -> Self {
        Self { roles }
    }

    pub async fn execute(&self, actor: &Actor) -> Result<Vec<RoleView>, AppError> {
        actor.require(permissions::MANAGE_ROLES)?;
        let roles = self.roles.list().await?;
        Ok(roles.iter().map(RoleView::from).collect())
    }
}

/// Lists the roles a user holds. Users may list their own; anyone else's
/// need [`permissions::MANAGE_ROLES`].
#[derive(Clone)]
pub struct ListUserRoles {
    roles: Arc<dyn RoleRepository>,
}

impl ListUserRoles {
    pub fn new(roles: Arc<dyn RoleRepository>) -> Self {
        Self { roles }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid) -> Result<Vec<RoleView>, AppError> {
        if !actor.is(user_id) {
            actor.require(permissions::MANAGE_ROLES)?;
        }
        let roles = self.roles.roles_of(user_id).await?;
        Ok(roles.iter().map(RoleView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use access_infrastructure::InMemoryRoleRepository;
    use kernel::ErrorKind;

    use super::*;
    use crate::testing::{admin, user};

    #[tokio::test]
    async fn only_role_managers_list_roles() {
        let list = ListRoles::new(Arc::new(InMemoryRoleRepository::default()));

        let roles = list.execute(&admin()).await.unwrap();
        let err = list.execute(&user(Uuid::now_v7())).await.unwrap_err();

        assert!(roles.iter().any(|role| role.name == "admin"));
        assert_eq!(err.kind(), ErrorKind::Forbidden);
    }

    #[tokio::test]
    async fn users_may_list_their_own_roles_only() {
        let list = ListUserRoles::new(Arc::new(InMemoryRoleRepository::default()));
        let ada = Uuid::now_v7();

        assert_eq!(list.execute(&user(ada), ada).await.unwrap(), vec![]);
        let err = list.execute(&user(Uuid::now_v7()), ada).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Forbidden);
    }
}
