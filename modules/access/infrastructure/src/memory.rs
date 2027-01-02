use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use access_domain::{
    AccessError, BrokenHolder, CallerPolicies, ChangeLog, Emptied, EmptyHolder, GrantRepository,
    Group, GroupId, GroupName, GroupRepository, HolderId, Holds, Layers, Member, Policy, PolicyId,
    PolicyName, PolicyRepository, PolicySource, Role, RoleId, RoleName, RoleRepository, Shipped,
    Standing, Stored, StoredGrants, StoredPolicy, authorization::PUTS,
};
use async_trait::async_trait;
use kernel::{AppError, Author, Change, ChangeFilter, Page, PageRequest, TenantId, Timestamp};
use platform::tenants::{Whom, works_for};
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
    everybodys: Arc<RwLock<Everybodys>>,
    /// What holds in each tenant by the code.
    shipped: Arc<Shipped>,
}

/// The deployment's state, and that of each tenant.
#[derive(Debug, Default)]
struct Everybodys {
    deployments: State,
    tenants: BTreeMap<TenantId, State>,
}

#[derive(Debug, Default)]
struct State {
    /// But for the built-in ones in a tenant, which are the deployment's.
    policies: BTreeMap<PolicyName, Policy>,
    roles: BTreeMap<RoleName, StoredRole>,
    /// In a tenant, those of its own roles, and those that its admin attached
    /// to a built-in one that ships without them.
    attachments: BTreeSet<(RoleName, PolicyName)>,
    /// What a tenant's admin took off a built-in role that ships with it.
    taken_off: BTreeSet<(RoleName, PolicyName)>,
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

/// What a tenant has that has nothing.
static NOTHING: State = State {
    policies: BTreeMap::new(),
    roles: BTreeMap::new(),
    attachments: BTreeSet::new(),
    taken_off: BTreeSet::new(),
    assignments: BTreeSet::new(),
    groups: BTreeMap::new(),
    group_roles: BTreeSet::new(),
    group_policies: BTreeSet::new(),
    members: BTreeMap::new(),
    principal_policies: BTreeSet::new(),
    changes: Vec::new(),
};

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
    /// The same, for a deployment with tenants, in each of which the built-in
    /// roles have the policies that `shipped` has with them (ADR 0221).
    #[must_use]
    pub fn with_tenants(mut self, shipped: Arc<Shipped>) -> Self {
        self.shipped = shipped;
        self
    }

    fn read(&self) -> RwLockReadGuard<'_, Everybodys> {
        self.everybodys
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Everybodys> {
        self.everybodys
            .write()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// What whoever the task works for sees of `all`.
    fn seen<'a>(&'a self, all: &'a Everybodys) -> Seen<'a> {
        match own_tenant() {
            None => Seen::of_the_deployment(all),
            Some(tenant) => self.seen_in(tenant, all),
        }
    }

    fn seen_in<'a>(&'a self, tenant: TenantId, all: &'a Everybodys) -> Seen<'a> {
        Seen {
            own: all.tenants.get(&tenant).unwrap_or(&NOTHING),
            above: Some(Above {
                deployments: &all.deployments,
                shipped: &self.shipped,
            }),
        }
    }
}

/// The tenant that the task works for. None for the deployment, and where
/// nobody said whom, as in most tests.
fn own_tenant() -> Option<TenantId> {
    works_for().and_then(Whom::tenant)
}

impl Everybodys {
    /// The state of whoever the task works for.
    fn own(&mut self) -> &mut State {
        match own_tenant() {
            None => &mut self.deployments,
            Some(tenant) => self.tenants.entry(tenant).or_default(),
        }
    }
}

/// The roles, groups and policies that somebody sees: the deployment its own,
/// and a tenant its own and the built-in ones.
struct Seen<'a> {
    own: &'a State,
    /// None for the deployment.
    above: Option<Above<'a>>,
}

/// Where a tenant has its built-in roles and policies from.
#[derive(Clone, Copy)]
struct Above<'a> {
    deployments: &'a State,
    shipped: &'a Shipped,
}

impl<'a> Seen<'a> {
    fn of_the_deployment(all: &'a Everybodys) -> Self {
        Self {
            own: &all.deployments,
            above: None,
        }
    }

    /// One of a tenant's own goes before a built-in one of its name, which a
    /// release brought later.
    fn policy(&self, name: &PolicyName) -> Option<&'a Policy> {
        let own = self.own.policies.get(name);
        own.or_else(|| self.built_in_policy(name))
    }

    /// What a tenant has of the deployment's.
    fn built_in_policy(&self, name: &PolicyName) -> Option<&'a Policy> {
        let found = self.above?.deployments.policies.get(name)?;
        found.is_built_in().then_some(found)
    }

    fn policies(&self) -> impl Iterator<Item = &'a Policy> {
        let above = self.above.map(|above| above.deployments.policies.keys());
        let names: BTreeSet<&PolicyName> = (self.own.policies.keys())
            .chain(above.into_iter().flatten())
            .collect();
        names.into_iter().filter_map(|name| self.policy(name))
    }

    /// The policy as it applies to a caller: a built-in one as the code ships
    /// it, in a tenant.
    fn applied(&self, name: &PolicyName) -> Option<Arc<Policy>> {
        let found = self.policy(name)?;
        let shipped = self
            .above
            .and_then(|above| above.shipped.policy(found.id()));
        Some(shipped.map_or_else(|| Arc::new(found.clone()), Arc::clone))
    }

    /// The policies that the code ships with `role`, but for those that the
    /// tenant's admin took off it. None for a role of the tenant's own, and for
    /// the deployment, whose roles have a link to each.
    fn shipped_with(&self, role: &RoleName) -> impl Iterator<Item = &'a Arc<Policy>> {
        let above = self.above;
        let above = above.filter(|_| !self.own.roles.contains_key(role));
        let ids = above.into_iter().flat_map(move |above| {
            let ids = above.shipped.with_role(Role::built_in_id(role));
            ids.filter_map(move |id| above.shipped.policy(id))
        });
        ids.filter(move |policy| {
            let link = (role.clone(), policy.name().clone());
            !self.own.taken_off.contains(&link)
        })
    }

    /// None for a role that has left the code, though a tenant's list may still
    /// name it.
    fn stored_role(&self, name: &RoleName) -> Option<&'a StoredRole> {
        let own = self.own.roles.get(name);
        own.or_else(|| self.built_in_role(name))
    }

    fn built_in_role(&self, name: &RoleName) -> Option<&'a StoredRole> {
        let found = self.above?.deployments.roles.get(name)?;
        found.built_in.then_some(found)
    }

    /// The built-in policies that one of a tenant's own goes before, each as it
    /// applies. Who holds one by what ships has it all the same.
    fn policies_behind(&self) -> impl Iterator<Item = &'a Arc<Policy>> {
        let names = self.own.policies.keys();
        names.filter_map(|name| {
            let id = self.built_in_policy(name)?.id();
            self.above?.shipped.policy(id)
        })
    }

    /// The same of roles, with the policies that ship with each.
    fn roles_behind(&self) -> impl Iterator<Item = Holds> {
        self.own.roles.keys().filter_map(|name| {
            let role = self.built_in_role(name)?;
            let ships = self.above?.shipped.with_role(role.id);
            Some(Holds {
                id: role.id.as_uuid(),
                name: name.to_string(),
                roles: Vec::new(),
                groups: Vec::new(),
                policies: in_order(ships.map(PolicyId::as_uuid)),
                standing: Standing::Counts,
            })
        })
    }

    fn role(&self, name: &RoleName) -> Option<Role> {
        let stored = self.stored_role(name)?;
        Some(Role::restore(
            stored.id,
            name.clone(),
            stored.description.clone(),
            stored.built_in,
            stored.built_in_revision,
            self.attached(name).into_iter().collect(),
        ))
    }

    fn roles(&self) -> Vec<Role> {
        let above = self.above.map(|above| above.deployments.roles.keys());
        let names: BTreeSet<&RoleName> = (self.own.roles.keys())
            .chain(above.into_iter().flatten())
            .collect();
        names
            .into_iter()
            .filter_map(|name| self.role(name))
            .collect()
    }

    /// The names of the policies that are attached to a role, and of those that
    /// ship with it.
    fn attached(&self, role: &RoleName) -> BTreeSet<PolicyName> {
        let attached = self.own.attached_to(role).cloned();
        let shipped = self.shipped_with(role).map(|policy| policy.name().clone());
        attached.chain(shipped).collect()
    }

    /// Whether the code ships `role` with `policy`, in a tenant: taking it off
    /// is then something to keep.
    fn ships(&self, role: &RoleName, policy: &PolicyName) -> bool {
        self.above.is_some_and(|above| {
            let (role_id, policy_id) = (Role::built_in_id(role), Policy::built_in_id(policy));
            !self.own.roles.contains_key(role) && above.shipped.attaches(role_id, policy_id)
        })
    }

    fn group(&self, name: &GroupName) -> Option<Group> {
        let stored = self.own.groups.get(name)?;
        let roles = self.own.group_roles.iter();
        let policies = self.own.group_policies.iter();
        Some(Group::restore(
            stored.id,
            name.clone(),
            stored.description.clone(),
            roles
                .filter(|(group, role)| group == name && self.stored_role(role).is_some())
                .map(|(_, role)| role.clone())
                .collect(),
            policies
                .filter(|(group, _)| group == name)
                .map(|(_, policy)| policy.clone())
                .collect(),
        ))
    }

    /// What applies to the principal, if the caller is one, and to everybody
    /// who holds `implicit`.
    fn held_by_caller(&self, principal_id: Option<Uuid>, implicit: &RoleName) -> CallerPolicies {
        let state = self.own;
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
        roles.retain(|role| self.stored_role(role).is_some());
        roles.insert(implicit.clone());
        let mut names: BTreeSet<&PolicyName> = (roles.iter())
            .flat_map(|role| state.attached_to(role))
            .collect();
        names.extend(
            state
                .group_policies
                .iter()
                .filter(|(group, _)| groups.contains(group))
                .map(|(_, policy)| policy),
        );
        names.extend(
            state
                .principal_policies
                .iter()
                .filter(|(holder, _)| Some(*holder) == principal_id)
                .map(|(_, policy)| policy),
        );
        let given = names.into_iter().filter_map(|name| self.applied(name));
        let shipped = roles.iter().flat_map(|role| self.shipped_with(role));
        let policies: BTreeMap<_, _> = given
            .chain(shipped.cloned())
            .map(|policy| ((policy.name().clone(), policy.id()), policy))
            .collect();
        CallerPolicies {
            groups: groups.into_iter().collect(),
            roles: roles.into_iter().collect(),
            policies: policies.into_values().collect(),
        }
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

    /// The policies that somebody attached to `role`: in a tenant without
    /// those that ship with a built-in one.
    fn attached_to(&self, role: &RoleName) -> impl Iterator<Item = &PolicyName> {
        let links = self.attachments.iter().filter(move |(of, _)| of == role);
        links.map(|(_, policy)| policy)
    }

    /// Whether it has something of `holder`'s.
    fn has(&self, holder: HolderId) -> bool {
        match holder {
            HolderId::Principal(id) => self.holds_something(id),
            HolderId::Role(id) => self.roles.values().any(|role| role.id == id),
            HolderId::Group(id) => self.groups.values().any(|group| group.id == id),
        }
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

    /// Takes the role `name` off everybody who has it, with what is attached to
    /// it.
    fn forget_role(&mut self, name: &RoleName) {
        self.attachments.retain(|(role, _)| role != name);
        self.taken_off.retain(|(role, _)| role != name);
        self.assignments.retain(|(_, role)| role != name);
        self.group_roles.retain(|(_, role)| role != name);
    }

    /// Takes the policy `name` off everything that has it.
    fn let_go_of(&mut self, name: &PolicyName) {
        self.attachments.retain(|(_, policy)| policy != name);
        self.taken_off.retain(|(_, policy)| policy != name);
        self.group_policies.retain(|(_, policy)| policy != name);
        self.principal_policies.retain(|(_, policy)| policy != name);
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
}

/// The ids of roles, groups and policies, by their names.
impl Seen<'_> {
    fn role_ids<'n>(&self, names: impl IntoIterator<Item = &'n RoleName>) -> Vec<Uuid> {
        let roles = names.into_iter().filter_map(|name| self.stored_role(name));
        in_order(roles.map(|role| role.id.as_uuid()))
    }

    fn group_ids<'n>(&self, names: impl IntoIterator<Item = &'n GroupName>) -> Vec<Uuid> {
        let groups = names.into_iter();
        let groups = groups.filter_map(|name| self.own.groups.get(name));
        in_order(groups.map(|group| group.id.as_uuid()))
    }

    fn policy_ids<'n>(&self, names: impl IntoIterator<Item = &'n PolicyName>) -> Vec<Uuid> {
        let policies = names.into_iter().filter_map(|name| self.policy(name));
        in_order(policies.map(|policy| policy.id().as_uuid()))
    }

    /// What the principal was given itself.
    fn held_by(&self, principal_id: Uuid) -> Holds {
        let own = |id: &Uuid| *id == principal_id;
        let roles = self.own.assignments.iter().filter(|(id, _)| own(id));
        let policies = (self.own.principal_policies.iter()).filter(|(id, _)| own(id));
        Holds {
            id: principal_id,
            name: String::new(),
            roles: self.role_ids(roles.map(|(_, role)| role)),
            groups: self.group_ids(&self.own.groups_of(principal_id)),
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
        let all = self.read();
        let seen = self.seen(&all);
        let policies = (seen.policies()).filter_map(|policy| seen.applied(policy.name()));
        let policies = policies.chain(seen.policies_behind().cloned());
        let policies = policies.map(|policy| StoredPolicy {
            id: policy.id().as_uuid(),
            name: policy.name().to_string(),
            document: Some(policy.document().clone()),
            standing: Standing::Counts,
        });
        let roles = seen.roles();
        let roles = roles.iter().map(|role| Holds {
            id: role.id().as_uuid(),
            name: role.name().to_string(),
            roles: Vec::new(),
            groups: Vec::new(),
            policies: seen.policy_ids(role.policies()),
            standing: Standing::Counts,
        });
        let groups = (seen.own.groups.keys()).filter_map(|name| seen.group(name));
        let mut stored = Stored {
            policies: policies.collect(),
            roles: roles.chain(seen.roles_behind()).collect(),
            groups: groups
                .map(|group| Holds {
                    id: group.id().as_uuid(),
                    name: group.name().to_string(),
                    roles: seen.role_ids(group.roles()),
                    groups: Vec::new(),
                    policies: seen.policy_ids(group.policies()),
                    standing: Standing::Counts,
                })
                .collect(),
        };
        stored.policies.sort_by(|a, b| a.name.cmp(&b.name));
        stored.roles.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(stored)
    }

    async fn holders(
        &self,
        roles: &[Uuid],
        groups: &[Uuid],
        policies: &[Uuid],
    ) -> Result<Vec<Holds>, AppError> {
        let all = self.read();
        let seen = self.seen(&all);
        let given: BTreeSet<Uuid> = (seen.own.assignments.iter().map(|(id, _)| *id))
            .chain(seen.own.members.keys().map(|(_, id)| *id))
            .chain(seen.own.principal_policies.iter().map(|(id, _)| *id))
            .collect();
        let one_of = |held: &[Uuid], these: &[Uuid]| held.iter().any(|id| these.contains(id));
        Ok(given
            .into_iter()
            .map(|id| seen.held_by(id))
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
        Ok(self.seen(&self.read()).policies().cloned().collect())
    }

    // Everything counts here: nobody else can change it.
    async fn list_what_counts(&self) -> Result<Vec<Policy>, AppError> {
        PolicyRepository::list(self).await
    }

    async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
        Ok(self.seen(&self.read()).policy(name).cloned())
    }

    async fn save(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
        let retired = state.policies.get(name).is_some_and(|stored| {
            stored.is_built_in()
                && stored.has_built_in_id()
                && stored.built_in_revision() <= Some(revision)
        });
        state.record(change, retired)?;
        if retired {
            state.let_go_of(name);
            state.policies.remove(name);
            // A tenant that has one of its own by that name keeps it.
            let tenants = all.tenants.values_mut();
            for tenant in tenants.filter(|tenant| !tenant.policies.contains_key(name)) {
                tenant.let_go_of(name);
            }
        }
        Ok(retired)
    }

    async fn policies_of(&self, principal_id: Uuid) -> Result<Vec<Policy>, AppError> {
        let all = self.read();
        let seen = self.seen(&all);
        Ok((seen.own.principal_policies.iter())
            .filter(|(holder, _)| *holder == principal_id)
            .filter_map(|(_, policy)| seen.policy(policy).cloned())
            .collect())
    }

    async fn attach_to(
        &self,
        principal_id: Uuid,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut all = self.write();
        if self.seen(&all).policy(policy).is_none() {
            return Err(AccessError::UnknownPolicy.into());
        }
        let state = all.own();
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
        let mut all = self.write();
        there(self.seen(&all).policy(policy).is_some())?;
        let state = all.own();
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
        Ok(self.seen(&self.read()).roles())
    }

    async fn list_what_counts(&self) -> Result<Vec<Role>, AppError> {
        RoleRepository::list(self).await
    }

    async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
        Ok(self.seen(&self.read()).role(name))
    }

    async fn save(&self, role: &Role, change: &Change) -> Result<(), AppError> {
        let mut all = self.write();
        let was_built_in = own_tenant().is_some() && {
            let deployments = all.deployments.roles.get(role.name());
            deployments.is_some_and(|stored| stored.id == Role::built_in_id(role.name()))
        };
        let state = all.own();
        let stored = state.roles.get(role.name());
        // Tenants' lists may still name one that left the code.
        if was_built_in && stored.is_none() {
            return Err(AccessError::NameTaken.into());
        }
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
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
        there(state.roles.contains_key(name))?;
        state.record(change, true)?;
        let deleted = state.roles.remove(name);
        state.forget_role(name);
        let was_built_in = deleted.is_some_and(|role| role.id == Role::built_in_id(name));
        // One that left the code goes from every tenant with the deployment's,
        // but for one that has one of its own by that name.
        if own_tenant().is_none() && was_built_in {
            let tenants = all.tenants.values_mut();
            for tenant in tenants.filter(|tenant| !tenant.roles.contains_key(name)) {
                tenant.forget_role(name);
            }
        }
        Ok(true)
    }

    async fn attach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut all = self.write();
        let seen = self.seen(&all);
        if seen.stored_role(role).is_none() {
            return Err(AccessError::UnknownRole.into());
        }
        if seen.policy(policy).is_none() {
            return Err(AccessError::UnknownPolicy.into());
        }
        let new = !seen.attached(role).contains(policy);
        let ships = seen.ships(role, policy);
        let state = all.own();
        state.record(change, new)?;
        let link = (role.clone(), policy.clone());
        state.taken_off.remove(&link);
        if new && !ships {
            state.attachments.insert(link);
        }
        Ok(new)
    }

    async fn detach(
        &self,
        role: &RoleName,
        policy: &PolicyName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut all = self.write();
        let seen = self.seen(&all);
        there(seen.stored_role(role).is_some() && seen.policy(policy).is_some())?;
        let held = seen.attached(role).contains(policy);
        let ships = seen.ships(role, policy);
        let state = all.own();
        state.record(change, held)?;
        let link = (role.clone(), policy.clone());
        state.attachments.remove(&link);
        if ships {
            state.taken_off.insert(link);
        }
        Ok(held)
    }

    async fn roles_of(&self, principal_id: Uuid) -> Result<Vec<Role>, AppError> {
        let all = self.read();
        let seen = self.seen(&all);
        Ok((seen.own.assignments.iter())
            .filter(|(holder, _)| *holder == principal_id)
            .filter_map(|(_, role)| seen.role(role))
            .collect())
    }

    async fn assign(
        &self,
        principal_id: Uuid,
        role: &RoleName,
        change: &Change,
    ) -> Result<bool, AppError> {
        let mut all = self.write();
        if self.seen(&all).stored_role(role).is_none() {
            return Err(AccessError::UnknownRole.into());
        }
        let state = all.own();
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
        let mut all = self.write();
        there(self.seen(&all).stored_role(role).is_some())?;
        let state = all.own();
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
        let all = self.read();
        let seen = self.seen(&all);
        Ok((seen.own.groups.keys())
            .filter_map(|name| seen.group(name))
            .collect())
    }

    async fn find(&self, name: &GroupName) -> Result<Option<Group>, AppError> {
        Ok(self.seen(&self.read()).group(name))
    }

    async fn save(&self, group: &Group, change: &Change) -> Result<(), AppError> {
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let seen = self.seen(&all);
        seen.own.known_group(group)?;
        if seen.stored_role(role).is_none() {
            return Err(AccessError::UnknownRole.into());
        }
        let state = all.own();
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
        let mut all = self.write();
        let seen = self.seen(&all);
        there(seen.own.groups.contains_key(group) && seen.stored_role(role).is_some())?;
        let state = all.own();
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
        let mut all = self.write();
        let seen = self.seen(&all);
        seen.own.known_group(group)?;
        if seen.policy(policy).is_none() {
            return Err(AccessError::UnknownPolicy.into());
        }
        let state = all.own();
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
        let mut all = self.write();
        let seen = self.seen(&all);
        there(seen.own.groups.contains_key(group) && seen.policy(policy).is_some())?;
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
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
        let mut all = self.write();
        let state = all.own();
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
        let all = self.read();
        let members: Vec<Member> = (self.seen(&all).own.members.iter())
            .filter(|((name, _), _)| name == group)
            .map(|((_, principal_id), added_at)| Member {
                principal_id: *principal_id,
                added_at: *added_at,
            })
            .collect();
        page.read(members, member_sort_key)
    }

    async fn groups_of(&self, principal_id: Uuid) -> Result<Vec<Group>, AppError> {
        let all = self.read();
        let seen = self.seen(&all);
        Ok((seen.own.groups_of(principal_id).iter())
            .filter_map(|name| seen.group(name))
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
        let all = self.read();
        let changes = (self.seen(&all).own.changes.iter())
            .filter(|change| filter.matches(change))
            .cloned();
        page.read(changes, Change::sort_key)
    }

    async fn was_ever_installed(&self, resource: &str) -> Result<bool, AppError> {
        // Starts make what is built in for the deployment.
        let all = self.read();
        Ok(all.deployments.changes.iter().any(|change| {
            change.resource == resource
                && change.by == Author::System
                && PUTS.iter().any(|put| put.name() == change.action)
        }))
    }
}

#[async_trait]
impl GrantRepository for InMemoryAccessStore {
    async fn forget(&self, principal_id: Uuid, change: &Change) -> Result<bool, AppError> {
        let mut all = self.write();
        let state = all.own();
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

    async fn tenant_of(&self, holder: HolderId) -> Result<Option<TenantId>, AppError> {
        let all = self.read();
        let mut tenants = all.tenants.iter();
        let found = tenants.find(|(_, state)| state.has(holder));
        Ok(found.map(|(tenant, _)| *tenant))
    }

    async fn find_broken(&self, holder: HolderId) -> Result<BrokenHolder, AppError> {
        // Nobody else writes here, so all that is there counts.
        Err(if self.seen(&self.read()).own.has(holder) {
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
        let all = self.read();
        Ok(Seen::of_the_deployment(&all).held_by_caller(principal_id, implicit))
    }

    async fn policies_in(
        &self,
        tenant: TenantId,
        principal_id: Uuid,
        implicit: &RoleName,
    ) -> Result<Layers, AppError> {
        let all = self.read();
        let held = |seen: Seen<'_>| seen.held_by_caller(Some(principal_id), implicit);
        Ok(Layers {
            deployments: held(Seen::of_the_deployment(&all)),
            tenants: held(self.seen_in(tenant, &all)),
        })
    }
}
