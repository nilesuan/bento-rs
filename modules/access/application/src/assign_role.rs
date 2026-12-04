use std::sync::Arc;

use access_domain::{AccessError, KnownUsers, RoleName, RoleRepository, permissions};
use kernel::{Actor, AppError, Clock};
use uuid::Uuid;

/// Gives a user a role. Needs [`permissions::MANAGE_ROLES`]. Giving a role
/// twice changes nothing. The user's next access token carries the new
/// grants.
#[derive(Clone)]
pub struct AssignRole {
    roles: Arc<dyn RoleRepository>,
    users: Arc<dyn KnownUsers>,
    clock: Arc<dyn Clock>,
}

impl AssignRole {
    pub fn new(
        roles: Arc<dyn RoleRepository>,
        users: Arc<dyn KnownUsers>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            roles,
            users,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid, role: &str) -> Result<(), AppError> {
        actor.require(permissions::MANAGE_ROLES)?;
        let role = RoleName::parse(role)?;
        if self.roles.find(&role).await?.is_none() {
            return Err(AccessError::UnknownRole.into());
        }
        if !self.users.exists(user_id).await? {
            return Err(AccessError::UnknownUser.into());
        }
        self.roles.assign(user_id, &role, self.clock.now()).await
    }
}

#[cfg(test)]
mod tests {
    use access_infrastructure::InMemoryRoleRepository;
    use kernel::{ErrorKind, SystemClock};

    use super::*;
    use crate::testing::{Users, admin, user};

    fn assign(roles: Arc<InMemoryRoleRepository>, users: Vec<Uuid>) -> AssignRole {
        AssignRole::new(roles, Arc::new(Users(users)), Arc::new(SystemClock))
    }

    #[tokio::test]
    async fn gives_a_known_user_a_known_role_once() {
        let roles = Arc::new(InMemoryRoleRepository::default());
        let ada = Uuid::now_v7();
        let assign = assign(roles.clone(), vec![ada]);

        assign.execute(&admin(), ada, "support").await.unwrap();
        assign.execute(&admin(), ada, "support").await.unwrap();

        let held = roles.roles_of(ada).await.unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].name().as_str(), "support");
    }

    #[tokio::test]
    async fn refuses_unknown_roles_and_users_and_non_managers() {
        let ada = Uuid::now_v7();
        let assign = assign(Arc::new(InMemoryRoleRepository::default()), vec![ada]);

        let role = assign.execute(&admin(), ada, "wizard").await.unwrap_err();
        assert_eq!(role.code(), "access.unknown_role");
        let unknown = assign
            .execute(&admin(), Uuid::now_v7(), "admin")
            .await
            .unwrap_err();
        assert_eq!(unknown.code(), "access.unknown_user");
        let denied = assign.execute(&user(ada), ada, "admin").await.unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Forbidden);
    }
}
