use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use access_domain::{
    AccessError, CallerPolicies, GrantRepository, Group, GroupId, GroupName, GroupRepository,
    Member, Policy, PolicyName, PolicyRepository, PolicySource, Role, RoleId, RoleName,
    RoleRepository,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::{AppError, Page, PageRequest};
use uuid::Uuid;

use crate::postgres::member_sort_key;

/// The access ports kept in memory: [`PolicyRepository`],
/// [`RoleRepository`], [`GroupRepository`] and [`PolicySource`] over one
/// shared state. For tests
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
    members: BTreeMap<(GroupName, Uuid), DateTime<Utc>>,
    principal_policies: BTreeSet<(Uuid, PolicyName)>,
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

/// What a later revision of the built-ins wrote, an earlier one may not
/// overwrite, as in Postgres. None counts as earlier than any.
fn not_older(stored: Option<Option<u32>>, saved: Option<u32>) -> Result<(), AppError> {
    match stored {
        Some(stored) if stored > saved => Err(AccessError::ChangedConcurrently.into()),
        _ => Ok(()),
    }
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

#[async_trait]
impl PolicyRepository for InMemoryAccessStore {
    async fn list(&self) -> Result<Vec<Policy>, AppError> {
        Ok(self.read().policies.values().cloned().collect())
    }

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
        Ok(self.read().policies.get(name).cloned())
    }

    async fn save(&self, policy: &Policy) -> Result<(), AppError> {
        let mut state = self.write();
        let stored = state.policies.get(policy.name());
        same_id(stored.map(Policy::id), policy.id())?;
        not_older(
            stored.map(Policy::built_in_revision),
            policy.built_in_revision(),
        )?;
        let policy = match stored {
            // An upsert keeps the first creation time, as in Postgres.
            Some(stored) => Policy::restore(
                policy.id(),
                policy.name().clone(),
                policy.description().to_owned(),
                policy.document().clone(),
                policy.is_built_in(),
                policy.built_in_revision(),
                stored.created_at(),
                policy.updated_at(),
            ),
            None => policy.clone(),
        };
        state.policies.insert(policy.name().clone(), policy);
        Ok(())
    }

    async fn install(&self, policy: &Policy, roles: &[RoleName]) -> Result<(), AppError> {
        let mut state = self.write();
        if state.policies.contains_key(policy.name()) {
            return Err(AppError::internal("policy already exists"));
        }
        if roles.iter().any(|role| !state.roles.contains_key(role)) {
            return Err(AccessError::UnknownRole.into());
        }
        state.policies.insert(policy.name().clone(), policy.clone());
        state.attachments.extend(
            roles
                .iter()
                .map(|role| (role.clone(), policy.name().clone())),
        );
        Ok(())
    }

    async fn delete(&self, name: &PolicyName) -> Result<(), AppError> {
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
        state.policies.remove(name);
        Ok(())
    }

    async fn retire(&self, name: &PolicyName) -> Result<(), AppError> {
        let mut state = self.write();
        state.attachments.retain(|(_, policy)| policy != name);
        state.group_policies.retain(|(_, policy)| policy != name);
        state
            .principal_policies
            .retain(|(_, policy)| policy != name);
        state.policies.remove(name);
        Ok(())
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
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        if !state.policies.contains_key(policy) {
            return Err(AccessError::UnknownPolicy.into());
        }
        state
            .principal_policies
            .insert((principal_id, policy.clone()));
        Ok(())
    }

    async fn detach_from(&self, principal_id: Uuid, policy: &PolicyName) -> Result<(), AppError> {
        self.write()
            .principal_policies
            .remove(&(principal_id, policy.clone()));
        Ok(())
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

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        Ok(self.read().role(name))
    }

    async fn save(&self, role: &Role) -> Result<(), AppError> {
        let mut state = self.write();
        let stored = state.roles.get(role.name());
        same_id(stored.map(|stored| stored.id), role.id())?;
        not_older(
            stored.map(|stored| stored.built_in_revision),
            role.built_in_revision(),
        )?;
        state
            .roles
            .insert(role.name().clone(), StoredRole::of(role));
        Ok(())
    }

    async fn install(
        &self,
        role: &Role,
        policies: &[PolicyName],
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        let stored = state.roles.get(role.name());
        same_id(stored.map(|stored| stored.id), role.id())?;
        not_older(
            stored.map(|stored| stored.built_in_revision),
            role.built_in_revision(),
        )?;
        if policies
            .iter()
            .any(|policy| !state.policies.contains_key(policy))
        {
            return Err(AccessError::UnknownPolicy.into());
        }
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

    async fn delete(&self, name: &RoleName) -> Result<(), AppError> {
        let mut state = self.write();
        state.roles.remove(name);
        state.attachments.retain(|(role, _)| role != name);
        state.assignments.retain(|(_, role)| role != name);
        state.group_roles.retain(|(_, role)| role != name);
        Ok(())
    }

    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        if !state.roles.contains_key(role) {
            return Err(AccessError::UnknownRole.into());
        }
        if !state.policies.contains_key(policy) {
            return Err(AccessError::UnknownPolicy.into());
        }
        state.attachments.insert((role.clone(), policy.clone()));
        Ok(())
    }

    async fn detach(&self, role: &RoleName, policy: &PolicyName) -> Result<(), AppError> {
        self.write()
            .attachments
            .remove(&(role.clone(), policy.clone()));
        Ok(())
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
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        if !state.roles.contains_key(role) {
            return Err(AccessError::UnknownRole.into());
        }
        state.assignments.insert((principal_id, role.clone()));
        Ok(())
    }

    async fn revoke(&self, principal_id: Uuid, role: &RoleName) -> Result<(), AppError> {
        self.write()
            .assignments
            .remove(&(principal_id, role.clone()));
        Ok(())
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

    async fn save(&self, group: &Group) -> Result<(), AppError> {
        let mut state = self.write();
        same_id(
            state.groups.get(group.name()).map(|stored| stored.id),
            group.id(),
        )?;
        state.groups.insert(
            group.name().clone(),
            StoredGroup {
                id: group.id(),
                description: group.description().to_owned(),
            },
        );
        Ok(())
    }

    async fn delete(&self, name: &GroupName) -> Result<(), AppError> {
        let mut state = self.write();
        state.groups.remove(name);
        state.group_roles.retain(|(group, _)| group != name);
        state.group_policies.retain(|(group, _)| group != name);
        state.members.retain(|(group, _), _| group != name);
        Ok(())
    }

    async fn assign_role(
        &self,
        group: &GroupName,
        role: &RoleName,
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        state.known_group(group)?;
        if !state.roles.contains_key(role) {
            return Err(AccessError::UnknownRole.into());
        }
        state.group_roles.insert((group.clone(), role.clone()));
        Ok(())
    }

    async fn revoke_role(&self, group: &GroupName, role: &RoleName) -> Result<(), AppError> {
        self.write()
            .group_roles
            .remove(&(group.clone(), role.clone()));
        Ok(())
    }

    async fn attach_policy(
        &self,
        group: &GroupName,
        policy: &PolicyName,
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        state.known_group(group)?;
        if !state.policies.contains_key(policy) {
            return Err(AccessError::UnknownPolicy.into());
        }
        state.group_policies.insert((group.clone(), policy.clone()));
        Ok(())
    }

    async fn detach_policy(&self, group: &GroupName, policy: &PolicyName) -> Result<(), AppError> {
        self.write()
            .group_policies
            .remove(&(group.clone(), policy.clone()));
        Ok(())
    }

    async fn add_member(
        &self,
        group: &GroupName,
        principal_id: Uuid,
        at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        state.known_group(group)?;
        state
            .members
            .entry((group.clone(), principal_id))
            .or_insert(at);
        Ok(())
    }

    async fn remove_member(&self, group: &GroupName, principal_id: Uuid) -> Result<(), AppError> {
        self.write().members.remove(&(group.clone(), principal_id));
        Ok(())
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
impl GrantRepository for InMemoryAccessStore {
    async fn forget(&self, principal_id: Uuid) -> Result<(), AppError> {
        let mut state = self.write();
        state
            .assignments
            .retain(|(holder, _)| *holder != principal_id);
        state
            .members
            .retain(|(_, member), _| *member != principal_id);
        state
            .principal_policies
            .retain(|(holder, _)| *holder != principal_id);
        Ok(())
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
