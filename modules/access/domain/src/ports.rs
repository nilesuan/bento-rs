use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use uuid::Uuid;

use crate::{Role, RoleName};

/// Where roles and role assignments are kept. Implemented in
/// `access-infrastructure` (Postgres and in-memory); every implementation
/// must behave the same.
#[async_trait]
pub trait RoleRepository: Send + Sync {
    /// Every role, by name.
    async fn list(&self) -> Result<Vec<Role>, AppError>;

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError>;

    /// The roles the user holds, by name.
    async fn roles_of(&self, user_id: Uuid) -> Result<Vec<Role>, AppError>;

    /// Gives the user an existing role. Giving it twice changes nothing.
    async fn assign(
        &self,
        user_id: Uuid,
        role: &RoleName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError>;

    /// Takes a role away. Taking away a role the user lacks changes nothing.
    async fn revoke(&self, user_id: Uuid, role: &RoleName) -> Result<(), AppError>;
}

/// Tells the access module whether a user exists, so roles are only given
/// to real users. `access-infrastructure` implements it on top of
/// `users-contracts`.
#[async_trait]
pub trait KnownUsers: Send + Sync {
    async fn exists(&self, user_id: Uuid) -> Result<bool, AppError>;
}
