use std::sync::{Arc, PoisonError, RwLock};

use access_domain::{Role, RoleName, RoleRepository};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use uuid::Uuid;

/// The roles the migrations create. [`InMemoryRoleRepository`] starts with
/// them; a Postgres test checks that both agree.
pub fn default_roles() -> Vec<Role> {
    let role = |name: &str, description: &str, grants: &[&str]| {
        Role::restore(
            RoleName::parse(name).expect("a valid built-in role name"),
            description,
            grants.iter().map(|grant| (*grant).to_owned()).collect(),
        )
    };
    vec![
        role("admin", "Can do everything.", &["*"]),
        role(
            "support",
            "Can look up any user and any order.",
            &["users.list", "users.read_any", "orders.read_any"],
        ),
    ]
}

/// [`RoleRepository`] kept in memory, starting with [`default_roles`]. For
/// tests and for running the server without a database. Behaves like
/// [`PgRoleRepository`](crate::PgRoleRepository).
#[derive(Debug, Clone)]
pub struct InMemoryRoleRepository {
    roles: Arc<Vec<Role>>,
    assignments: Arc<RwLock<Vec<(Uuid, RoleName)>>>,
}

impl Default for InMemoryRoleRepository {
    fn default() -> Self {
        Self {
            roles: Arc::new(default_roles()),
            assignments: Arc::default(),
        }
    }
}

#[async_trait]
impl RoleRepository for InMemoryRoleRepository {
    async fn list(&self) -> Result<Vec<Role>, AppError> {
        let mut roles = self.roles.to_vec();
        roles.sort_by(|a, b| a.name().cmp(b.name()));
        Ok(roles)
    }

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        Ok(self.roles.iter().find(|role| role.name() == name).cloned())
    }

    async fn roles_of(&self, user_id: Uuid) -> Result<Vec<Role>, AppError> {
        let assignments = self
            .assignments
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let mut roles: Vec<Role> = self
            .roles
            .iter()
            .filter(|role| assignments.contains(&(user_id, role.name().clone())))
            .cloned()
            .collect();
        roles.sort_by(|a, b| a.name().cmp(b.name()));
        Ok(roles)
    }

    async fn assign(
        &self,
        user_id: Uuid,
        role: &RoleName,
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut assignments = self
            .assignments
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let assignment = (user_id, role.clone());
        if !assignments.contains(&assignment) {
            assignments.push(assignment);
        }
        Ok(())
    }

    async fn revoke(&self, user_id: Uuid, role: &RoleName) -> Result<(), AppError> {
        self.assignments
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(holder, held)| !(*holder == user_id && held == role));
        Ok(())
    }
}
