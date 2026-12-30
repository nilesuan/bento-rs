use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use access_domain::{
    AccessError, BrokenHolder, CallerPolicies, ChangeLog, Emptied, EmptyHolder, GrantRepository,
    Group, GroupId, GroupName, GroupRepository, HolderId, Holds, Member, Policy, PolicyName,
    PolicyRepository, PolicySource, Role, RoleId, RoleName, RoleRepository, Standing, Stored,
    StoredGrants, StoredPolicy, authorization::PUTS,
};
use async_trait::async_trait;
use kernel::{AppError, Author, Change, ChangeFilter, Page, PageRequest, Timestamp};
use uuid::Uuid;

use crate::postgres::member_sort_key;

/// The access ports kept in memory: [`PolicyRepository`],
/// [`RoleRepository`], [`GroupRepository`], [`PolicySource`],
/// [`StoredGrants`] and [`ChangeLog`] over one shared state, which each write
/// changes and records under one lock. For tests
/// and for running the server without a database. Starts empty, like a
/// fresh database; `InstallBuiltIns` adds the built-ins. Behaves like
/// [`PgAccessStore`](crate::PgAccessStore); the contract tests in
/// `tests/contract.rs` check both.
#[derive(Debug, Clone, Default)]
pub struct InMemoryAccessStore {
    state: Arc<RwLock<State>>,
}

#[derive(Debug, Default)]
struct State {
    policies: BTreeMap<PolicyName, Policy>,
    roles: BTreeMap<RoleName, StoredRole>,
    attachments: BTreeSet<(RoleName, PolicyName)>,
    assignments: BTreeSet<(Uuid, RoleName)>,
    groups: BTreeMap<GroupName, StoredGroup>,
    group_roles: BTreeSet<(GroupName, RoleName)>,
    group_policies: BTreeSet<(GroupName, PolicyName)>,
    /// When each member was added to each group.
    members: BTreeMap<(GroupName, Uuid), Timestamp>,
    principal_policies: BTreeSet<(Uuid, PolicyName)>,
    /// The record of every change, in the order made.
    changes: Vec<Change>,
}

#[derive(Debug, Clone)]
struct StoredRole {
    id: RoleId,
    description: String,
    built_in: bool,
    built_in_revision: Option<u32>,
}

impl StoredRole {
    fn of(role: &Role) -> Self {
        Self {
            id: role.id(),
            description: role.description().to_owned(),
            built_in: role.is_built_in(),
            built_in_revision: role.built_in_revision(),
        }
    }
}

#[derive(Debug, Clone)]
struct StoredGroup {
    id: GroupId,
    description: String,
}

/// A name is unique, as in Postgres: saving another id under a name that
/// is taken fails, as a request that lost a race to create it does.
fn same_id<Id: PartialEq>(stored: Option<Id>, saved: Id) -> Result<(), AppError> {
    match stored {
        Some(stored) if stored != saved => Err(AccessError::ChangedConcurrently.into()),
        _ => Ok(()),
    }
}

/// A role or a policy is installed only while its name and its id are both
/// free, as in Postgres: another server that creates the same built-in takes
/// both.
fn free(taken: bool) -> Result<(), AppError> {
    if taken {
        Err(AccessError::ChangedConcurrently.into())
    } else {
        Ok(())
    }
}

/// What is to be deleted, or what something is to be taken from or off, has
/// to be there still, as in Postgres.
fn there(is_there: bool) -> Result<(), AppError> {
    if is_there {
        Ok(())
    } else {
        Err(AccessError::ChangedConcurrently.into())
    }
}

/// What a later revision of the built-ins wrote, an earlier one may not
/// overwrite, as in Postgres. None counts as earlier than any.
fn not_older(stored: Option<Option<u32>>, saved: Option<u32>) -> Result<(), AppError> {
    match stored {
        Some(stored) if stored > saved => Err(AccessError::ChangedConcurrently.into()),
        _ => Ok(()),
    }
}

/// `policy` as an update stores it over `stored`: it keeps the time of its
/// creation, as in Postgres.
fn updated(stored: &Policy, policy: &Policy) -> Policy {
    Policy::restore(
        policy.id(),
        policy.name().clone(),
        policy.description().to_owned(),
        policy.document().clone(),
        policy.is_built_in(),
        policy.built_in_revision(),
        stored.created_at(),
        policy.updated_at(),
    )
}

impl InMemoryAccessStore {
    fn read(&self) -> RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// Records `change` if the write is to change anything, before the
    /// write, as Postgres does in the write's transaction: a record whose
    /// id is taken fails, as the primary key does there, and the write must
    /// not then happen. Returns `changed`.
    fn record(&mut self, change: &Change, changed: bool) -> Result<bool, AppError> {
        if changed {
            if self.changes.iter().any(|recorded| recorded.id == change.id) {
                return Err(AppError::internal("a change with this id is recorded"));
            }
            self.changes.push(change.clone());
        }
        Ok(changed)
    }

    /// Whether the principal was given anything that it still has.
    fn holds_something(&self, principal_id: Uuid) -> bool {
        let is_its = |holder: &Uuid| *holder == principal_id;
        self.assignments.iter().any(|(holder, _)| is_its(holder))
            || self.members.keys().any(|(_, member)| is_its(member))
            || self
                .principal_policies
                .iter()
                .any(|(holder, _)| is_its(holder))
    }

    fn group(&self, name: &GroupName) -> Option<Group> {
        let stored = self.groups.get(name)?;
        let roles = self
            .group_roles
            .iter()
            .filter(|(group, _)| group == name)
            .map(|(_, role)| role.clone())
            .collect();
        let policies = self
            .group_policies
            .iter()
            .filter(|(group, _)| group == name)
            .map(|(_, policy)| policy.clone())
            .collect();
        Some(Group::restore(
            stored.id,
            name.clone(),
            stored.description.clone(),
            roles,
            policies,
        ))
    }

    /// The groups the principal is a member of.
    fn groups_of(&self, principal_id: Uuid) -> BTreeSet<GroupName> {
        self.members
            .keys()
            .filter(|(_, member)| *member == principal_id)
            .map(|(group, _)| group.clone())
            .collect()
    }

    fn known_group(&self, name: &GroupName) -> Result<(), AppError> {
        if self.groups.contains_key(name) {
            Ok(())
        } else {
            Err(AccessError::UnknownGroup.into())
        }
    }

    fn role(&self, name: &RoleName) -> Option<Role> {
        let stored = self.roles.get(name)?;
        let policies = self
            .attachments
            .iter()
            .filter(|(role, _)| role == name)
            .map(|(_, policy)| policy.clone())
            .collect();
        Some(Role::restore(
            stored.id,
            name.clone(),
            stored.description.clone(),
            stored.built_in,
            stored.built_in_revision,
            policies,
        ))
    }
}

/// The ids of roles, groups and policies, by their names.
impl State {
    fn role_ids<'n>(&self, names: impl IntoIterator<Item = &'n RoleName>) -> Vec<Uuid> {
        let roles = names.into_iter().filter_map(|name| self.roles.get(name));
        in_order(roles.map(|role| role.id.as_uuid()))
    }

    fn group_ids<'n>(&self, names: impl IntoIterator<Item = &'n GroupName>) -> Vec<Uuid> {
        let groups = names.into_iter().filter_map(|name| self.groups.get(name));
        in_order(groups.map(|group| group.id.as_uuid()))
    }

    fn policy_ids<'n>(&self, names: impl IntoIterator<Item = &'n PolicyName>) -> Vec<Uuid> {
        let policies = names.into_iter().filter_map(|name| self.policies.get(name));
        in_order(policies.map(|policy| policy.id().as_uuid()))
    }

    /// What the principal was given itself.
    fn held_by(&self, principal_id: Uuid) -> Holds {
        let own = |id: &Uuid| *id == principal_id;
        let roles = self.assignments.iter().filter(|(id, _)| own(id));
        let policies = self.principal_policies.iter().filter(|(id, _)| own(id));
        Holds {
            id: principal_id,
            name: String::new(),
            roles: self.role_ids(roles.map(|(_, role)| role)),
            groups: self.group_ids(&self.groups_of(principal_id)),
            policies: self.policy_ids(policies.map(|(_, policy)| policy)),
            standing: Standing::Counts,
        }
    }
}

fn in_order(ids: impl IntoIterator<Item = Uuid>) -> Vec<Uuid> {
    let ids: BTreeSet<Uuid> = ids.into_iter().collect();
    ids.into_iter().collect()
}

// Nothing is signed here, and everything counts: nobody else can change it.
#[async_trait]
impl StoredGrants for InMemoryAccessStore {
    async fn all(&self) -> Result<Stored, AppError> {
        let state = self.read();
        let policies = state.policies.values().map(|policy| StoredPolicy {
            id: policy.id().as_uuid(),
            name: policy.name().to_string(),
            document: Some(policy.document().clone()),
            standing: Standing::Counts,
        });
        let roles = state.roles.keys().filter_map(|name| state.role(name));
        let groups = state.groups.keys().filter_map(|name| state.group(name));
        Ok(Stored {
            policies: policies.collect(),
            roles: roles
                .map(|role| Holds {
                    id: role.id().as_uuid(),
                    name: role.name().to_string(),
                    roles: Vec::new(),
                    groups: Vec::new(),
                    policies: state.policy_ids(role.policies()),
                    standing: Standing::Counts,
                })
                .collect(),
            groups: groups
                .map(|group| Holds {
                    id: group.id().as_uuid(),
                    name: group.name().to_string(),
                    roles: state.role_ids(group.roles()),
                    groups: Vec::new(),
                    policies: state.policy_ids(group.policies()),
                    standing: Standing::Counts,
                })
                .collect(),
        })
    }

    async fn holders(
        &self,
        roles: &[Uuid],
        groups: &[Uuid],
        policies: &[Uuid],
    ) -> Result<Vec<Holds>, AppError> {
        let state = self.read();
        let given: BTreeSet<Uuid> = (state.assignments.iter().map(|(id, _)| *id))
            .chain(state.members.keys().map(|(_, id)| *id))
            .chain(state.principal_policies.iter().map(|(id, _)| *id))
            .collect();
        let one_of = |held: &[Uuid], these: &[Uuid]| held.iter().any(|id| these.contains(id));
        Ok(given
            .into_iter()
            .map(|id| state.held_by(id))
            .filter(|held| {
                one_of(&held.roles, roles)
                    || one_of(&held.groups, groups)
                    || one_of(&held.policies, policies)
            })
            .collect())
    }
}

#[async_trait]
impl PolicyRepository for InMemoryAccessStore {
    async fn list(&self) -> Result<Vec<Policy>, AppError> {
        Ok(self.read().policies.values().cloned().collect())
    }

    // Everything counts here: nobody else can change it.
    async fn list_what_counts(&self) -> Result<Vec<Policy>, AppError> {
        PolicyRepository::list(self).await
    }

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
        Ok(self.read().policies.get(name).cloned())
    }

    async fn save(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
        let mut state = self.write();
        let stored = state.policies.get(policy.name());
        same_id(stored.map(Policy::id), policy.id())?;
        not_older(
            stored.map(Policy::built_in_revision),
            policy.built_in_revision(),
        )?;
        let policy = stored.map_or_else(|| policy.clone(), |stored| updated(stored, policy));
        state.record(change, true)?;
        state.policies.insert(policy.name().clone(), policy);
        Ok(())
    }

    async fn install(
        &self,
        policy: &Policy,
        roles: &[RoleName],
        change: &Change,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        free(
            state
                .policies
                .values()
                .any(|stored| stored.name() == policy.name() || stored.id() == policy.id()),
        )?;
        if roles.iter().any(|role| !state.roles.contains_key(role)) {
            return Err(AccessError::UnknownRole.into());
        }
        state.record(change, true)?;
        state.policies.insert(policy.name().clone(), policy.clone());
        state.attachments.extend(
            roles
                .iter()
                .map(|role| (role.clone(), policy.name().clone())),
        );
        Ok(())
    }

    async fn sync(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
        if !policy.has_built_in_id() {
            return Err(AccessError::NameTaken.into());
        }
        let mut state = self.write();
        let stored = state
            .policies
            .get(policy.name())
            .filter(|stored| stored.is_built_in() && stored.id() == policy.id())
            .ok_or(AccessError::ChangedConcurrently)?;
        not_older(Some(stored.built_in_revision()), policy.built_in_revision())?;
        let policy = updated(stored, policy);
        state.record(change, true)?;
        state.policies.insert(policy.name().clone(), policy);
        Ok(())
    }

    async fn delete(&self, name: &PolicyName, change: &Change) -> Result<bool, AppError> {
        let mut state = self.write();
        let in_use = state.attachments.iter().any(|(_, policy)| policy == name)
            || state
                .group_policies
                .iter()
                .any(|(_, policy)| policy == name)
            || state
                .principal_policies
                .iter()
                .any(|(_, policy)| policy == name);
        if in_use {
            return Err(AccessError::PolicyInUse.into());
        }
        there(state.policies.contains_key(name))?;
        state.record(change, true)?;
        state.policies.remove(name);
        Ok(true)
    }

    async fn retire(
        &self,
        name: &PolicyName,
        revision: u32,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        let retired = state.policies.get(name).is_some_and(|stored| {
            stored.is_built_in()
                && stored.has_built_in_id()
                && stored.built_in_revision() <= Some(revision)
        });
        state.record(change, retired)?;
        if retired {
            state.attachments.retain(|(_, policy)| policy != name);
            state.group_policies.retain(|(_, policy)| policy != name);
            state
                .principal_policies
                .retain(|(_, policy)| policy != name);
            state.policies.remove(name);
        }
        Ok(retired)
    }

    async fn policies_of(&self, principal_id: Uuid) -> Result<Vec<Policy>, AppError> {
        let state = self.read();
        Ok(state
            .principal_policies
            .iter()
            .filter(|(holder, _)| *holder == principal_id)
            .filter_map(|(_, policy)| state.policies.get(policy).cloned())
            .collect())
    }

    async fn attach_to(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        if !state.policies.contains_key(policy) {
            return Err(AccessError::UnknownPolicy.into());
        }
        let link = (principal_id, policy.clone());
        let new = !state.principal_policies.contains(&link);
        state.record(change, new)?;
        state.principal_policies.insert(link);
        Ok(new)
    }

    async fn detach_from(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.policies.contains_key(policy))?;
        let link = (principal_id, policy.clone());
        let held = state.principal_policies.contains(&link);
        state.record(change, held)?;
        state.principal_policies.remove(&link);
        Ok(held)
    }
}

#[async_trait]
impl RoleRepository for InMemoryAccessStore {
    async fn list(&self) -> Result<Vec<Role>, AppError> {
        let state = self.read();
        Ok(state
            .roles
            .keys()
            .filter_map(|name| state.role(name))
            .collect())
    }

    async fn list_what_counts(&self) -> Result<Vec<Role>, AppError> {
        RoleRepository::list(self).await
    }

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        Ok(self.read().role(name))
    }

    async fn save(&self, role: &Role, change: &Change) -> Result<(), AppError> {
        let mut state = self.write();
        let stored = state.roles.get(role.name());
        same_id(stored.map(|stored| stored.id), role.id())?;
        not_older(
            stored.map(|stored| stored.built_in_revision),
            role.built_in_revision(),
        )?;
        state.record(change, true)?;
        state
            .roles
            .insert(role.name().clone(), StoredRole::of(role));
        Ok(())
    }

    async fn install(
        &self,
        role: &Role,
        policies: &[PolicyName],
        change: &Change,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        free(
            state
                .roles
                .iter()
                .any(|(name, stored)| name == role.name() || stored.id == role.id()),
        )?;
        if policies
            .iter()
            .any(|policy| !state.policies.contains_key(policy))
        {
            return Err(AccessError::UnknownPolicy.into());
        }
        state.record(change, true)?;
        state
            .roles
            .insert(role.name().clone(), StoredRole::of(role));
        state.attachments.extend(
            policies
                .iter()
                .map(|policy| (role.name().clone(), policy.clone())),
        );
        Ok(())
    }

    async fn sync(&self, role: &Role, change: &Change) -> Result<(), AppError> {
        if !role.has_built_in_id() {
            return Err(AccessError::NameTaken.into());
        }
        let mut state = self.write();
        let stored = state
            .roles
            .get(role.name())
            .filter(|stored| stored.built_in && stored.id == role.id())
            .ok_or(AccessError::ChangedConcurrently)?;
        not_older(Some(stored.built_in_revision), role.built_in_revision())?;
        state.record(change, true)?;
        state
            .roles
            .insert(role.name().clone(), StoredRole::of(role));
        Ok(())
    }

    async fn delete(&self, name: &RoleName, change: &Change) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.roles.contains_key(name))?;
        state.record(change, true)?;
        state.roles.remove(name);
        state.attachments.retain(|(role, _)| role != name);
        state.assignments.retain(|(_, role)| role != name);
        state.group_roles.retain(|(_, role)| role != name);
        Ok(true)
    }

    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        if !state.roles.contains_key(role) {
            return Err(AccessError::UnknownRole.into());
        }
        if !state.policies.contains_key(policy) {
            return Err(AccessError::UnknownPolicy.into());
        }
        let link = (role.clone(), policy.clone());
        let new = !state.attachments.contains(&link);
        state.record(change, new)?;
        state.attachments.insert(link);
        Ok(new)
    }

    async fn detach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.roles.contains_key(role) && state.policies.contains_key(policy))?;
        let link = (role.clone(), policy.clone());
        let held = state.attachments.contains(&link);
        state.record(change, held)?;
        state.attachments.remove(&link);
        Ok(held)
    }

    async fn roles_of(&self, principal_id: Uuid) -> Result<Vec<Role>, AppError> {
        let state = self.read();
        Ok(state
            .assignments
            .iter()
            .filter(|(holder, _)| *holder == principal_id)
            .filter_map(|(_, role)| state.role(role))
            .collect())
    }

    async fn assign(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        if !state.roles.contains_key(role) {
            return Err(AccessError::UnknownRole.into());
        }
        let link = (principal_id, role.clone());
        let new = !state.assignments.contains(&link);
        state.record(change, new)?;
        state.assignments.insert(link);
        Ok(new)
    }

    async fn revoke(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.roles.contains_key(role))?;
        let link = (principal_id, role.clone());
        let held = state.assignments.contains(&link);
        state.record(change, held)?;
        state.assignments.remove(&link);
        Ok(held)
    }
}

#[async_trait]
impl GroupRepository for InMemoryAccessStore {
    async fn list(&self) -> Result<Vec<Group>, AppError> {
        let state = self.read();
        Ok(state
            .groups
            .keys()
            .filter_map(|name| state.group(name))
            .collect())
    }

    async fn find(&self, name: &GroupName) -> Result<Option<Group>, AppError> {
        Ok(self.read().group(name))
    }

    async fn save(&self, group: &Group, change: &Change) -> Result<(), AppError> {
        let mut state = self.write();
        same_id(
            state.groups.get(group.name()).map(|stored| stored.id),
            group.id(),
        )?;
        state.record(change, true)?;
        state.groups.insert(
            group.name().clone(),
            StoredGroup {
                id: group.id(),
                description: group.description().to_owned(),
            },
        );
        Ok(())
    }

    async fn delete(&self, name: &GroupName, change: &Change) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.groups.contains_key(name))?;
        state.record(change, true)?;
        state.groups.remove(name);
        state.group_roles.retain(|(group, _)| group != name);
        state.group_policies.retain(|(group, _)| group != name);
        state.members.retain(|(group, _), _| group != name);
        Ok(true)
    }

    async fn assign_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        state.known_group(group)?;
        if !state.roles.contains_key(role) {
            return Err(AccessError::UnknownRole.into());
        }
        let link = (group.clone(), role.clone());
        let new = !state.group_roles.contains(&link);
        state.record(change, new)?;
        state.group_roles.insert(link);
        Ok(new)
    }

    async fn revoke_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.groups.contains_key(group) && state.roles.contains_key(role))?;
        let link = (group.clone(), role.clone());
        let held = state.group_roles.contains(&link);
        state.record(change, held)?;
        state.group_roles.remove(&link);
        Ok(held)
    }

    async fn attach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        state.known_group(group)?;
        if !state.policies.contains_key(policy) {
            return Err(AccessError::UnknownPolicy.into());
        }
        let link = (group.clone(), policy.clone());
        let new = !state.group_policies.contains(&link);
        state.record(change, new)?;
        state.group_policies.insert(link);
        Ok(new)
    }

    async fn detach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.groups.contains_key(group) && state.policies.contains_key(policy))?;
        let link = (group.clone(), policy.clone());
        let held = state.group_policies.contains(&link);
        state.record(change, held)?;
        state.group_policies.remove(&link);
        Ok(held)
    }

    async fn add_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        state.known_group(group)?;
        let key = (group.clone(), principal_id);
        let new = !state.members.contains_key(&key);
        state.record(change, new)?;
        // Adding again keeps the time it was first added.
        state.members.entry(key).or_insert(change.at);
        Ok(new)
    }

    async fn remove_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut state = self.write();
        there(state.groups.contains_key(group))?;
        let key = (group.clone(), principal_id);
        let member = state.members.contains_key(&key);
        state.record(change, member)?;
        state.members.remove(&key);
        Ok(member)
    }

    async fn members(
        &self,
        group: &GroupName,
        page: PageRequest,
    ) -> Result<Page<Member>, AppError> {
        let state = self.read();
        let members: Vec<Member> = state
            .members
            .iter()
            .filter(|((name, _), _)| name == group)
            .map(|((_, principal_id), added_at)| Member {
                principal_id: *principal_id,
                added_at: *added_at,
            })
            .collect();
        page.read(members, member_sort_key)
    }

    async fn groups_of(&self, principal_id: Uuid) -> Result<Vec<Group>, AppError> {
        let state = self.read();
        Ok(state
            .groups_of(principal_id)
            .iter()
            .filter_map(|name| state.group(name))
            .collect())
    }
}

#[async_trait]
impl ChangeLog for InMemoryAccessStore {
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError> {
        let state = self.read();
        let changes = state
            .changes
            .iter()
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }

    async fn was_ever_installed(&self, resource: &str) -> Result<bool, AppError> {
        Ok(self.read().changes.iter().any(|change| {
            change.resource == resource
                && change.by == Author::System
                && PUTS.iter().any(|put| put.name() == change.action)
        }))
    }
}

#[async_trait]
impl GrantRepository for InMemoryAccessStore {
    async fn forget(&self, principal_id: Uuid, change: &Change) -> Result<bool, AppError> {
        let mut state = self.write();
        let held = state.holds_something(principal_id);
        state.record(change, held)?;
        state
            .assignments
            .retain(|(holder, _)| *holder != principal_id);
        state
            .members
            .retain(|(_, member), _| *member != principal_id);
        state
            .principal_policies
            .retain(|(holder, _)| *holder != principal_id);
        Ok(held)
    }

    async fn find_broken(&self, holder: HolderId) -> Result<BrokenHolder, AppError> {
        let state = self.read();
        let is_there = match holder {
            HolderId::Principal(id) => state.holds_something(id),
            HolderId::Role(id) => state.roles.values().any(|role| role.id == id),
            HolderId::Group(id) => state.groups.values().any(|group| group.id == id),
        };
        // Nobody else writes here, so all that is there counts.
        Err(if is_there {
            AccessError::RowCounts.into()
        } else {
            AccessError::NoSuchRow.into()
        })
    }

    async fn clear(&self, holder: &EmptyHolder, _: &Change) -> Result<Emptied, AppError> {
        self.find_broken(holder.id()).await?;
        Ok(Emptied::default())
    }
}

#[async_trait]
impl PolicySource for InMemoryAccessStore {
    async fn policies_for(
        &self,
        principal_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError> {
        let state = self.read();
        let groups = principal_id
            .map(|id| state.groups_of(id))
            .unwrap_or_default();
        let mut roles: BTreeSet<RoleName> = state
            .assignments
            .iter()
            .filter(|(holder, _)| Some(*holder) == principal_id)
            .map(|(_, role)| role.clone())
            .collect();
        roles.extend(
            state
                .group_roles
                .iter()
                .filter(|(group, _)| groups.contains(group))
                .map(|(_, role)| role.clone()),
        );
        roles.insert(implicit.clone());
        let names: BTreeSet<&PolicyName> = state
            .attachments
            .iter()
            .filter(|(role, _)| roles.contains(role))
            .map(|(_, policy)| policy)
            .chain(
                state
                    .group_policies
                    .iter()
                    .filter(|(group, _)| groups.contains(group))
                    .map(|(_, policy)| policy),
            )
            .chain(
                state
                    .principal_policies
                    .iter()
                    .filter(|(holder, _)| Some(*holder) == principal_id)
                    .map(|(_, policy)| policy),
            )
            .collect();
        let policies = names
            .into_iter()
            .filter_map(|name| state.policies.get(name).cloned())
            .collect();
        Ok(CallerPolicies {
            groups: groups.into_iter().collect(),
            roles: roles.into_iter().collect(),
            policies,
        })
    }
}
