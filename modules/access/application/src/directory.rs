use std::{collections::BTreeSet, sync::Arc};

use access_contracts::PermissionDirectory;
use access_domain::RoleRepository;
use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

/// The access module's implementation of its public contract,
/// [`PermissionDirectory`]. `server` passes it to the identity module.
#[derive(Clone)]
pub struct PermissionDirectoryService {
    roles: Arc<dyn RoleRepository>,
}

impl PermissionDirectoryService {
    pub fn new(roles: Arc<dyn RoleRepository>) -> Self {
        Self { roles }
    }
}

#[async_trait]
impl PermissionDirectory for PermissionDirectoryService {
    async fn permissions_of(&self, user_id: Uuid) -> Result<Vec<String>, AppError> {
        let roles = self.roles.roles_of(user_id).await?;
        let grants: BTreeSet<&String> = roles.iter().flat_map(|role| role.grants()).collect();
        Ok(grants.into_iter().cloned().collect())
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
    async fn a_users_permissions_are_the_grants_of_their_roles() {
        let roles = Arc::new(InMemoryRoleRepository::default());
        let ada = Uuid::now_v7();
        let directory = PermissionDirectoryService::new(roles.clone());
        assert!(directory.permissions_of(ada).await.unwrap().is_empty());

        AssignRole::new(roles, Arc::new(Users(vec![ada])), Arc::new(SystemClock))
            .execute(&admin(), ada, "support")
            .await
            .unwrap();

        assert_eq!(
            directory.permissions_of(ada).await.unwrap(),
            vec!["orders.read_any", "users.list", "users.read_any"]
        );
    }
}
