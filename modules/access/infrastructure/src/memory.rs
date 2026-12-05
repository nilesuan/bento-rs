use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use access_domain::{
    AccessError, CallerPolicies, Policy, PolicyName, PolicyRepository, PolicySource, Role,
    RoleName, RoleRepository,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use uuid::Uuid;

/// The access ports kept in memory: [`PolicyRepository`],
/// [`RoleRepository`] and [`PolicySource`] over one shared state. For tests
/// and for running the server without a database. Starts empty, like a
/// fresh database; `InstallBuiltIns` adds the built-ins. Behaves like
/// [`PgAccessStore`](crate::PgAccessStore); the contract tests in
/// `tests/postgres.rs` check both.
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
}

#[derive(Debug, Clone)]
struct StoredRole {
    description: String,
    built_in: bool,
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
    fn role(&self, name: &RoleName) -> Option<Role> {
        let stored = self.roles.get(name)?;
        let policies = self
            .attachments
            .iter()
            .filter(|(role, _)| role == name)
            .map(|(_, policy)| policy.clone())
            .collect();
        Some(Role::restore(
            name.clone(),
            stored.description.clone(),
            stored.built_in,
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
        let policy = match state.policies.get(policy.name()) {
            // An upsert keeps the first creation time, as in Postgres.
            Some(stored) => Policy::restore(
                policy.name().clone(),
                policy.description().to_owned(),
                policy.document().clone(),
                policy.is_built_in(),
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
        if state.attachments.iter().any(|(_, policy)| policy == name) {
            return Err(AccessError::PolicyInUse.into());
        }
        state.policies.remove(name);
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
        self.write().roles.insert(
            role.name().clone(),
            StoredRole {
                description: role.description().to_owned(),
                built_in: role.is_built_in(),
            },
        );
        Ok(())
    }

    async fn delete(&self, name: &RoleName) -> Result<(), AppError> {
        let mut state = self.write();
        state.roles.remove(name);
        state.attachments.retain(|(role, _)| role != name);
        state.assignments.retain(|(_, role)| role != name);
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

    async fn roles_of(&self, user_id: Uuid) -> Result<Vec<Role>, AppError> {
        let state = self.read();
        Ok(state
            .assignments
            .iter()
            .filter(|(holder, _)| *holder == user_id)
            .filter_map(|(_, role)| state.role(role))
            .collect())
    }

    async fn assign(
        &self,
        user_id: Uuid,
        role: &RoleName,
        _at: DateTime<Utc>,
    ) -> Result<(), AppError> {
        let mut state = self.write();
        if !state.roles.contains_key(role) {
            return Err(AccessError::UnknownRole.into());
        }
        state.assignments.insert((user_id, role.clone()));
        Ok(())
    }

    async fn revoke(&self, user_id: Uuid, role: &RoleName) -> Result<(), AppError> {
        self.write().assignments.remove(&(user_id, role.clone()));
        Ok(())
    }
}

#[async_trait]
impl PolicySource for InMemoryAccessStore {
    async fn policies_for(
        &self,
        user_id: Option<Uuid>,
        implicit: &RoleName,
    ) -> Result<CallerPolicies, AppError> {
        let state = self.read();
        let mut roles: BTreeSet<RoleName> = state
            .assignments
            .iter()
            .filter(|(holder, _)| Some(*holder) == user_id)
            .map(|(_, role)| role.clone())
            .collect();
        roles.insert(implicit.clone());
        let names: BTreeSet<&PolicyName> = state
            .attachments
            .iter()
            .filter(|(role, _)| roles.contains(role))
            .map(|(_, policy)| policy)
            .collect();
        let policies = names
            .into_iter()
            .filter_map(|name| state.policies.get(name).cloned())
            .collect();
        Ok(CallerPolicies {
            roles: roles.into_iter().collect(),
            policies,
        })
    }
}
