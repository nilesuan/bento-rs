use std::sync::Arc;

use access_domain::{AccessError, RoleName, RoleRepository, permissions};
use kernel::{Actor, AppError};
use uuid::Uuid;

/// Takes a role away from a user. Needs [`permissions::MANAGE_ROLES`].
/// Access tokens already issued keep their grants until they expire, which
/// takes at most the access-token lifetime (15 minutes by default).
#[derive(Clone)]
pub struct RevokeRole {
    roles: Arc<dyn RoleRepository>,
}

impl RevokeRole {
    pub fn new(roles: Arc<dyn RoleRepository>) -> Self {
        Self { roles }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid, role: &str) -> Result<(), AppError> {
        actor.require(permissions::MANAGE_ROLES)?;
        let role = RoleName::parse(role)?;
        if self.roles.find(&role).await?.is_none() {
            return Err(AccessError::UnknownRole.into());
        }
        self.roles.revoke(user_id, &role).await
    }
}

#[cfg(test)]
mod tests {
    use access_infrastructure::InMemoryRoleRepository;
    use kernel::SystemClock;

    use super::*;
    use crate::{
        AssignRole,
        testing::{Users, admin},
    };

    #[tokio::test]
    async fn takes_a_role_away() {
        let roles = Arc::new(InMemoryRoleRepository::default());
        let ada = Uuid::now_v7();
        AssignRole::new(
            roles.clone(),
            Arc::new(Users(vec![ada])),
            Arc::new(SystemClock),
        )
        .execute(&admin(), ada, "support")
        .await
        .unwrap();

        RevokeRole::new(roles.clone())
            .execute(&admin(), ada, "support")
            .await
            .unwrap();

        assert!(roles.roles_of(ada).await.unwrap().is_empty());
    }
}
