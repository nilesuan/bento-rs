//! Access use cases, one file each.

mod assign_role;
mod directory;
mod list_roles;
mod revoke_role;
mod view;

use std::sync::Arc;

use access_domain::{KnownUsers, RoleRepository};
use kernel::Clock;

pub use assign_role::AssignRole;
pub use directory::PermissionDirectoryService;
pub use list_roles::{ListRoles, ListUserRoles};
pub use revoke_role::RevokeRole;
pub use view::RoleView;

/// Every access use case, cloned into each transport (REST, GraphQL).
#[derive(Clone)]
pub struct AccessUseCases {
    pub list_roles: ListRoles,
    pub list_user_roles: ListUserRoles,
    pub assign_role: AssignRole,
    pub revoke_role: RevokeRole,
}

impl AccessUseCases {
    pub fn new(
        roles: Arc<dyn RoleRepository>,
        users: Arc<dyn KnownUsers>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            list_roles: ListRoles::new(roles.clone()),
            list_user_roles: ListUserRoles::new(roles.clone()),
            assign_role: AssignRole::new(roles.clone(), users, clock),
            revoke_role: RevokeRole::new(roles),
        }
    }
}

/// Test doubles shared by the use-case tests.
#[cfg(test)]
mod testing {
    use access_domain::KnownUsers;
    use async_trait::async_trait;
    use kernel::{Actor, AppError};
    use uuid::Uuid;

    /// A [`KnownUsers`] that knows a fixed set of users.
    pub struct Users(pub Vec<Uuid>);

    #[async_trait]
    impl KnownUsers for Users {
        async fn exists(&self, user_id: Uuid) -> Result<bool, AppError> {
            Ok(self.0.contains(&user_id))
        }
    }

    pub fn admin() -> Actor {
        Actor::user(Uuid::now_v7(), ["*"])
    }

    pub fn user(id: Uuid) -> Actor {
        Actor::user(id, Vec::<String>::new())
    }
}
