use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::{AppError, Page, PageRequest};
use uuid::Uuid;

use crate::{Group, GroupName, Member, Policy, PolicyName, Role, RoleName};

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
    /// `access.policy_in_use` while the policy is attached to a role, a
    /// group or a principal.
    async fn delete(&self, name: &PolicyName) -> Result<(), AppError>;

    /// Deletes the policy with every attachment, to roles, groups and
    /// principals: for a built-in policy that left the code.
    async fn retire(&self, name: &PolicyName) -> Result<(), AppError>;

    /// The policies attached to the principal itself, by name: not those
    /// of its roles or groups.
    async fn policies_of(&self, principal_id: Uuid) -> Result<Vec<Policy>, AppError>;

    /// Attaches an existing policy to a principal. Attaching it twice
    /// changes nothing.
    async fn attach_to(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError>;

    /// Detaching a policy that is not attached changes nothing.
    async fn detach_from(&self, principal_id: Uuid, policy: &PolicyName) -> Result<(), AppError>;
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

    /// Deletes the role with its attachments, and takes it from the
    /// principals and groups that hold it; a missing one changes nothing.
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

/// Where groups, their members, and the roles and policies given to them
/// are kept. Implemented in `access-infrastructure` (Postgres and
/// in-memory); every implementation must behave the same.
#[async_trait]
pub trait GroupRepository: Send + Sync {
    /// Every group, by name, with its roles and policies.
    async fn list(&self) -> Result<Vec<Group>, AppError>;

    async fn find(&self, name: &GroupName) -> Result<Option<Group>, AppError>;

    /// Inserts the group, or updates the description of the one with its
    /// name. Its members, roles and policies are untouched.
    async fn save(&self, group: &Group) -> Result<(), AppError>;

    /// Deletes the group with its memberships, roles and policies; a
    /// missing one changes nothing.
    async fn delete(&self, name: &GroupName) -> Result<(), AppError>;

    /// Gives an existing group an existing role. Giving it twice changes
    /// nothing.
    async fn assign_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError>;

    /// Taking away a role the group lacks changes nothing.
    async fn revoke_role(&self, group: &GroupName, role: &RoleName) -> Result<(), AppError>;

    /// Attaches an existing policy to an existing group. Attaching it twice
    /// changes nothing.
    async fn attach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        at: DateTime<Utc>,
    ) -> Result<(), AppError>;

    /// Detaching a policy that is not attached changes nothing.
    async fn detach_policy(&self, group: &GroupName, policy: &PolicyName) -> Result<(), AppError>;

    /// Adds a principal to an existing group. Adding it twice changes
    /// nothing: it keeps the time it was first added.
    async fn add_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        at: DateTime<Utc>,
    ) -> Result<(), AppError>;

    /// Removing a principal that is not a member changes nothing.
    async fn remove_member(&self, group: &GroupName, principal_id: Uuid) -> Result<(), AppError>;

    /// The group's members, the most recently added first, a page at a
    /// time. An unknown group has none.
    async fn members(&self, group: &GroupName, page: PageRequest)
    -> Result<Page<Member>, AppError>;

    /// The groups the principal is a member of, by name.
    async fn groups_of(&self, principal_id: Uuid) -> Result<Vec<Group>, AppError>;
}

/// What the authorizer reads on every request. Kept apart from the
/// repositories so that it can be answered differently, from a cache for
/// example, without touching anything else.
#[async_trait]
pub trait PolicySource: Send + Sync {
    /// What applies to a caller, each once:
    /// - its groups;
    /// - its roles: those `principal_id` was given, those of its groups,
    ///   and `implicit`;
    /// - its policies: those attached to any of its roles or groups, or to
    ///   the principal itself.
    async fn policies_for(
        &self,
        principal_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError>;
}

/// The groups and roles a caller holds, and the policies that apply to it,
/// each by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallerPolicies {
    pub groups: Vec<GroupName>,
    pub roles: Vec<RoleName>,
    pub policies: Vec<Policy>,
}

/// Tells the access module whether a user exists, so that roles, groups and
/// policies are only given to real users. In the server, the users module answers, through a
/// bridge (`server/src/bridges/access.rs`).
#[async_trait]
pub trait KnownUsers: Send + Sync {
    async fn exists(&self, user_id: Uuid) -> Result<bool, AppError>;
}
