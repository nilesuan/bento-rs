use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use uuid::Uuid;

use crate::{Policy, PolicyName, Role, RoleName};

/// Where policies are kept. Implemented in `access-infrastructure`
/// (Postgres and in-memory); every implementation must behave the same.
#[async_trait]
pub trait PolicyRepository: Send + Sync {
    /// Every policy, by name.
    async fn list(&self) -> Result<Vec<Policy>, AppError>;

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError>;

    /// Inserts the policy, or replaces the one with its name.
    async fn save(&self, policy: &Policy) -> Result<(), AppError>;

    /// Creates a new policy and its initial attachments atomically.
    async fn install(&self, policy: &Policy, roles: &[RoleName]) -> Result<(), AppError>;

    /// Deletes the policy; a missing one changes nothing. Fails with
    /// `access.policy_in_use` while the policy is attached to a role.
    async fn delete(&self, name: &PolicyName) -> Result<(), AppError>;
}

/// Where roles, the policies attached to them, and the users given them
/// are kept. Implemented in `access-infrastructure` (Postgres and
/// in-memory); every implementation must behave the same.
#[async_trait]
pub trait RoleRepository: Send + Sync {
    /// Every role, by name, with its policies.
    async fn list(&self) -> Result<Vec<Role>, AppError>;

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError>;

    /// Inserts the role, or updates the description and built-in flag of
    /// the one with its name. Its policies and members are untouched.
    async fn save(&self, role: &Role) -> Result<(), AppError>;

    /// Deletes the role with its attachments and memberships; a missing one
    /// changes nothing.
    async fn delete(&self, name: &RoleName) -> Result<(), AppError>;

    /// Attaches an existing policy to an existing role. Attaching twice
    /// changes nothing.
    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError>;

    /// Detaching a policy that is not attached changes nothing.
    async fn detach(&self, role: &RoleName, policy: &PolicyName) -> Result<(), AppError>;

    /// The roles the user was given, by name. Implicit roles are not included.
    async fn roles_of(&self, user_id: Uuid) -> Result<Vec<Role>, AppError>;

    /// Gives the user an existing role. Giving it twice changes nothing.
    async fn assign(
        &self,
        user_id: Uuid,
        role: &RoleName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError>;

    /// Taking away a role the user lacks changes nothing.
    async fn revoke(&self, user_id: Uuid, role: &RoleName) -> Result<(), AppError>;
}

/// What the authorizer reads on every request. Kept apart from the
/// repositories so that it can be answered differently, from a cache for
/// example, without touching anything else.
#[async_trait]
pub trait PolicySource: Send + Sync {
    /// The roles of a caller (those `user_id` was given, plus `implicit`)
    /// and every policy attached to any of them, each once.
    async fn policies_for(
        &self,
        user_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError>;
}

/// The roles a caller holds and the policies that apply to them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallerPolicies {
    pub roles: Vec<RoleName>,
    pub policies: Vec<Policy>,
}

/// Tells the access module whether a user exists, so roles are only given
/// to real users. In the server, the users module answers, through a
/// bridge (`server/src/bridges/access.rs`).
#[async_trait]
pub trait KnownUsers: Send + Sync {
    async fn exists(&self, user_id: Uuid) -> Result<bool, AppError>;
}
