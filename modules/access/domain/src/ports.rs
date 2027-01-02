use std::sync::Arc;

use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest, TenantId};
use uuid::Uuid;

use crate::{
    BrokenHolder, Emptied, EmptyHolder, Group, GroupName, HolderId, Member, Policy, PolicyName,
    Principal, Role, RoleName,
};

/// Where policies are kept. Implemented in `access-infrastructure`
/// (Postgres and in-memory); every implementation must behave the same.
///
/// Every method that writes takes the [`Change`] that records the write,
/// and saves it in the same transaction (ADR 0041): a write never happens
/// without its record, nor a record without its write. A write that finds
/// nothing to do, such as attaching a policy twice, returns `false` and
/// records nothing. A link keeps the change's time as its own.
///
/// A write that takes something away returns `false` only where it found the
/// role, the policy or the group, and saw that the other does not have it:
/// whoever asked for it is told that it is gone. One that is not there itself
/// was there when the use case read it, or that had said so. So the write
/// fails with `access.changed_concurrently`, and changes and records nothing.
///
/// What is stored and does not count (ADR 0182) is never returned as if it
/// were not there, nor changed as if it did: every method that meets it, in
/// each of these repositories, fails with an internal error that
/// [`DoesNotCount`](crate::DoesNotCount) caused, but where it says otherwise.
#[async_trait]
pub trait PolicyRepository: Send + Sync {
    /// Every policy, by name.
    async fn list(&self) -> Result<Vec<Policy>, AppError>;

    /// As [`list`](Self::list), for a server that starts, which one policy
    /// that does not count must not stop: that one is left out, and an error
    /// in the log names it.
    async fn list_what_counts(&self) -> Result<Vec<Policy>, AppError>;

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError>;

    /// Inserts the policy, or replaces the one with its name. Fails with
    /// `access.changed_concurrently`, and changes and records nothing, when
    /// another id holds the name, when the stored one records a later
    /// revision of the built-ins than `policy` does, or when somebody deletes
    /// it at the same moment.
    async fn save(&self, policy: &Policy, change: &Change) -> Result<(), AppError>;

    /// Creates a new policy and its initial attachments atomically, with one
    /// record for the whole. Fails with `access.changed_concurrently`, and
    /// changes and records nothing, when its name or its id is taken: a
    /// built-in's id comes from its name, so another server that starts at
    /// the same moment creates it with both (ADR 0122).
    async fn install(
        &self,
        policy: &Policy,
        roles: &[RoleName],
        change: &Change,
    ) -> Result<(), AppError>;

    /// Brings a stored built-in policy in step with `policy`, which is what
    /// was read and then changed. When it was created, and its attachments,
    /// stay as they are. Fails with `access.changed_concurrently`, and
    /// changes and records nothing, once what was read is gone or no longer
    /// built in, or records a later revision of the built-ins than `policy`
    /// does: an older build never overwrites what a newer one wrote, nor
    /// brings back what it retired, even when both start at once (ADR 0122).
    ///
    /// Where the stored one does not count, nothing that it says does, be it
    /// its revision: the whole of `policy` is written in its place, which
    /// the code ships, or which counted when it was read.
    ///
    /// Fails with `access.name_taken`, and changes and records nothing, where
    /// somebody else gave its name to another row; and where `policy` is that
    /// other row, whose id is [not a built-in's](Policy::has_built_in_id).
    async fn sync(&self, policy: &Policy, change: &Change) -> Result<(), AppError>;

    /// Deletes the policy. Fails with `access.policy_in_use` while the policy
    /// is attached to a role, a group or a principal, and with
    /// `access.changed_concurrently` when it is gone.
    async fn delete(&self, name: &PolicyName, change: &Change) -> Result<bool, AppError>;

    /// Deletes a built-in policy that left the code, with every attachment,
    /// to roles, groups and principals, and one record for the whole. An
    /// attachment that is made at the same moment goes with it, or fails.
    /// Whoever has it and does not count goes on not counting, as when a
    /// role is deleted. Changes nothing when the policy is gone, when the one
    /// of that name is not built in, as an admin's is not, or has another id
    /// than [the built-in's](Policy::has_built_in_id), or when it records a
    /// later revision of the built-ins than `revision`.
    async fn retire(
        &self,
        name: &PolicyName,
        revision: u32,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// The policies attached to the principal itself, by name: not those
    /// of its roles or groups.
    async fn policies_of(&self, principal_id: Uuid) -> Result<Vec<Policy>, AppError>;

    /// Attaches an existing policy to a principal. Attaching it twice
    /// changes nothing.
    async fn attach_to(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Detaching a policy that is not attached changes nothing. Fails with
    /// `access.changed_concurrently` when the policy is gone.
    async fn detach_from(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError>;
}

/// Where roles, the policies attached to them, and the users given them
/// are kept. Implemented in `access-infrastructure` (Postgres and
/// in-memory); every implementation must behave the same. Each write saves
/// its [`Change`], as [`PolicyRepository`]'s do.
#[async_trait]
pub trait RoleRepository: Send + Sync {
    /// Every role, by name, with its policies.
    async fn list(&self) -> Result<Vec<Role>, AppError>;

    /// As [`list`](Self::list), for a server that starts, as
    /// [`PolicyRepository::list_what_counts`]: a role that does not count is
    /// left out, and so is a policy that does not from the roles that have
    /// it.
    async fn list_what_counts(&self) -> Result<Vec<Role>, AppError>;

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError>;

    /// Inserts the role, or updates the description, the built-in flag and
    /// the revision of the built-ins of the one with its name. Its policies
    /// and members are untouched. Fails with `access.changed_concurrently`,
    /// and changes and records nothing, when another id holds the name, when
    /// the stored one records a later revision of the built-ins than `role`
    /// does, or when somebody deletes it at the same moment.
    async fn save(&self, role: &Role, change: &Change) -> Result<(), AppError>;

    /// Creates a new role with these existing policies attached, atomically,
    /// with one record for the whole: a new built-in role never stays without
    /// the policies it ships with. Fails with `access.changed_concurrently`,
    /// and changes and records nothing, when its name or its id is taken, as
    /// [`PolicyRepository::install`] does, and with `access.unknown_policy`
    /// when one of the policies is gone.
    async fn install(
        &self,
        role: &Role,
        policies: &[PolicyName],
        change: &Change,
    ) -> Result<(), AppError>;

    /// Brings a stored built-in role in step with `role`, which is what was
    /// read and then changed: into an ordinary role, when the code retires
    /// it. Its policies and members are untouched. Fails with
    /// `access.changed_concurrently`, and changes and records nothing, when
    /// [`PolicyRepository::sync`] would; and for a role that does not count,
    /// whose policies the code cannot tell. Fails with `access.name_taken` for
    /// one whose id is [not a built-in's](Role::has_built_in_id).
    async fn sync(&self, role: &Role, change: &Change) -> Result<(), AppError>;

    /// Deletes the role with its attachments, and takes it from the
    /// principals and groups that hold it. Fails with
    /// `access.changed_concurrently` when it is gone. A holder that does not
    /// count goes on not counting, and an error in the log names it.
    async fn delete(&self, name: &RoleName, change: &Change) -> Result<bool, AppError>;

    /// Attaches an existing policy to an existing role. Attaching twice
    /// changes nothing.
    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Detaching a policy that is not attached changes nothing. Fails with
    /// `access.changed_concurrently` when the role or the policy is gone.
    async fn detach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// The roles the principal (a user or a service account) was given,
    /// by name. Implicit roles are not included.
    async fn roles_of(&self, principal_id: Uuid) -> Result<Vec<Role>, AppError>;

    /// Gives the principal an existing role. Giving it twice changes
    /// nothing.
    async fn assign(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Taking away a role the principal lacks changes nothing. Fails with
    /// `access.changed_concurrently` when the role is gone.
    async fn revoke(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError>;
}

/// Where groups, their members, and the roles and policies given to them
/// are kept. Implemented in `access-infrastructure` (Postgres and
/// in-memory); every implementation must behave the same. Each write saves
/// its [`Change`], as [`PolicyRepository`]'s do.
#[async_trait]
pub trait GroupRepository: Send + Sync {
    /// Every group, by name, with its roles and policies.
    async fn list(&self) -> Result<Vec<Group>, AppError>;

    async fn find(&self, name: &GroupName) -> Result<Option<Group>, AppError>;

    /// Inserts the group, or updates the description of the one with its
    /// name. Its members, roles and policies are untouched. Fails with
    /// `access.changed_concurrently`, and changes and records nothing, when
    /// another id holds the name, or when somebody deletes it at the same
    /// moment.
    async fn save(&self, group: &Group, change: &Change) -> Result<(), AppError>;

    /// Deletes the group with its memberships, roles and policies. Fails with
    /// `access.changed_concurrently` when it is gone. A member that does not
    /// count goes on not counting, as when a role is deleted.
    async fn delete(&self, name: &GroupName, change: &Change) -> Result<bool, AppError>;

    /// Gives an existing group an existing role. Giving it twice changes
    /// nothing.
    async fn assign_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Taking away a role the group lacks changes nothing. Fails with
    /// `access.changed_concurrently` when the group or the role is gone.
    async fn revoke_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Attaches an existing policy to an existing group. Attaching it twice
    /// changes nothing.
    async fn attach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Detaching a policy that is not attached changes nothing. Fails with
    /// `access.changed_concurrently` when the group or the policy is gone.
    async fn detach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Adds a principal to an existing group. Adding it twice changes
    /// nothing: it keeps the time it was first added.
    async fn add_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// Removing a principal that is not a member changes nothing. Fails with
    /// `access.changed_concurrently` when the group is gone.
    async fn remove_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError>;

    /// The group's members, the most recently added first, a page at a
    /// time. An unknown group has none.
    async fn members(&self, group: &GroupName, page: PageRequest)
    -> Result<Page<Member>, AppError>;

    /// The groups the principal is a member of, by name.
    async fn groups_of(&self, principal_id: Uuid) -> Result<Vec<Group>, AppError>;
}

/// What the authorizer reads on every request. Kept apart from the
/// repositories so that it can be answered differently without touching
/// anything else, but never from a cache: a change applies from the
/// caller's next request, and a cached answer could outlive a removed
/// permission.
#[async_trait]
pub trait PolicySource: Send + Sync {
    /// What applies to a caller, each once:
    /// - its groups;
    /// - its roles: those `principal_id` was given, those of its groups,
    ///   and `implicit`;
    /// - its policies: those attached to any of its roles or groups, or to
    ///   the principal itself.
    ///
    /// `implicit` counts by its name where it was never made, as before the
    /// first start. Where the module had made it and somebody else deleted
    /// it, it is like one that does not count (ADR 0182): what it denied would
    /// be allowed.
    async fn policies_for(
        &self,
        principal_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError>;

    /// What applies to a caller in `tenant`: what the deployment gives them,
    /// which is what [`policies_for`](Self::policies_for) says, and what the
    /// tenant does. In the tenant, a built-in role has the policies that it
    /// ships with, but for those that the tenant's admin took off it, and
    /// those that they attached. Who belongs to the tenant, nobody asks here.
    ///
    /// Whomever the task works for, it reads these two, and nothing of any
    /// other tenant's.
    async fn policies_in(
        &self,
        tenant: TenantId,
        principal_id: Uuid,
        implicit: &RoleName,
    ) -> Result<Layers, AppError>;
}

/// The groups and roles a caller holds, and the policies that apply to it,
/// each by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallerPolicies {
    pub groups: Vec<GroupName>,
    pub roles: Vec<RoleName>,
    pub policies: Vec<Arc<Policy>>,
}

/// What a caller holds of the deployment's, and of the tenant that they are
/// in: nothing for who is in none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layers {
    pub deployments: CallerPolicies,
    pub tenants: CallerPolicies,
}

/// Tells the access module which principals exist, so that roles, groups
/// and policies are only given to real ones. In the server, the users module
/// answers for users and the identity module for service accounts, through
/// a bridge (`framework/src/bridges/access.rs`).
#[async_trait]
pub trait KnownPrincipals: Send + Sync {
    /// The principal with this id, if a user or a service account has it.
    async fn find(&self, id: Uuid) -> Result<Option<Principal>, AppError>;

    /// Those of `ids` that a user or a service account has, in any order: one
    /// call for many. An id that both have, which only something other than
    /// this program can bring about, is there as each of the two. So is that of
    /// a user which a service account ever had: whoever adds the one can delete
    /// the other. Fails if one of them cannot be read.
    async fn find_all(&self, ids: &[Uuid]) -> Result<Vec<Principal>, AppError>;
}

/// What principals were given: roles, memberships and policies.
#[async_trait]
pub trait GrantRepository: Send + Sync {
    /// Takes away every role, group membership and policy given to the
    /// principal, whose module deleted it, and saves `change` in the same
    /// transaction: one record for all of it, which names who deleted the
    /// principal and with what action. Returns whether it took anything
    /// away; doing it twice changes nothing and records nothing. What the
    /// principal holds goes whether it counts or not.
    async fn forget(&self, principal_id: Uuid, change: &Change) -> Result<bool, AppError>;

    /// The tenant whose the row of `holder` is, as the database says, whoever
    /// the task works for. None for the deployment's, and where there is none.
    async fn tenant_of(&self, holder: HolderId) -> Result<Option<TenantId>, AppError>;

    /// What the row of `holder` says, though it does not count, for an
    /// operator who repairs it: also that of a principal who was given
    /// something and has no row. Fails with `access.row_counts` for one that
    /// counts, as every one does until only signed ones do
    /// (`APP_ENCRYPTION`), and with `access.no_such_row` where there is none.
    /// A principal who has nothing left may have a row still, so it may be
    /// either. Fails with an internal error where nobody can tell whether it
    /// counts: without the root key, or where the version of the module's key
    /// that signed it is lost.
    async fn find_broken(&self, holder: HolderId) -> Result<BrokenHolder, AppError>;

    /// Empties the lists of `holder`, whose row does not count, and writes
    /// the row as `holder` says, whatever it held: it counts from then on, and
    /// `change` is its record. Those who have the role or the group keep it.
    /// A built-in role has no policy then, in a tenant as well: what ships with
    /// it is taken off it there.
    /// Fails, and changes and records nothing, as
    /// [`find_broken`](Self::find_broken) does, and with `access.name_taken`
    /// when another role or group has the name.
    async fn clear(&self, holder: &EmptyHolder, change: &Change) -> Result<Emptied, AppError>;
}

/// The records of the changes that the repositories saved (ADR 0041). Read
/// only: nothing changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;

    /// Whether a start ever installed the built-in role or policy `resource`:
    /// whether a record says that the system made one of that name, or changed
    /// what it says ([`PUTS`](crate::authorization::PUTS)). As current as the
    /// writes are.
    ///
    /// Such a record stays, so this never goes back to no. No other record
    /// changes the answer, since whoever writes to the database can add one:
    /// not one of a deletion, whoever it names, nor one of what an admin made,
    /// who may have had a role of that name before a release shipped it.
    async fn was_ever_installed(&self, resource: &str) -> Result<bool, AppError>;
}
