//! Access use cases, one file each, and [`PolicyAuthorizer`], the
//! `kernel::Authorizer` that every module asks.

mod add_group_member;
mod assign_group_role;
mod assign_role;
mod attach_group_policy;
mod attach_role_policy;
mod attach_user_policy;
mod authorizer;
mod check_admin_role;
mod clear_grants;
mod delete_group;
mod delete_policy;
mod delete_role;
mod detach_group_policy;
mod detach_role_policy;
mod detach_user_policy;
mod get_policy;
mod grants;
#[cfg(test)]
mod in_a_tenant;
mod install_built_ins;
mod list_admins;
mod list_changes;
mod list_group_members;
mod list_groups;
mod list_policies;
mod list_roles;
mod list_user_groups;
mod list_user_policies;
mod list_user_roles;
mod lookup;
mod put_group;
mod put_policy;
mod put_role;
mod remove_group_member;
mod revoke_group_role;
mod revoke_role;
mod view;

use std::sync::Arc;

use access_domain::{
    Admins, Catalog, ChangeLog, GroupRepository, KnownPrincipals, PolicyRepository, Powers,
    RoleRepository, StoredGrants,
};
use kernel::{Authorizer, ChangeRecords, Clock};

pub use add_group_member::AddGroupMember;
pub use assign_group_role::AssignGroupRole;
pub use assign_role::AssignRole;
pub use attach_group_policy::AttachGroupPolicy;
pub use attach_role_policy::AttachRolePolicy;
pub use attach_user_policy::AttachUserPolicy;
pub use authorizer::PolicyAuthorizer;
pub use check_admin_role::CheckAdminRole;
pub use clear_grants::{ClearGrants, ClearedGrants};
pub use delete_group::DeleteGroup;
pub use delete_policy::DeletePolicy;
pub use delete_role::DeleteRole;
pub use detach_group_policy::DetachGroupPolicy;
pub use detach_role_policy::DetachRolePolicy;
pub use detach_user_policy::DetachUserPolicy;
pub use get_policy::GetPolicy;
pub use grants::AccessGrantsService;
pub use install_built_ins::{InstallBuiltIns, InstalledBuiltIns};
pub use list_admins::{AdminView, AdminsView, ListAdmins, PowerView, Step, Who};
pub use list_changes::ListChanges;
pub use list_group_members::ListGroupMembers;
pub use list_groups::ListGroups;
pub use list_policies::ListPolicies;
pub use list_roles::ListRoles;
pub use list_user_groups::ListUserGroups;
pub use list_user_policies::ListUserPolicies;
pub use list_user_roles::ListUserRoles;
pub use put_group::PutGroup;
pub use put_policy::{PutPolicy, PutPolicyInput};
pub use put_role::PutRole;
pub use remove_group_member::RemoveGroupMember;
pub use revoke_group_role::RevokeGroupRole;
pub use revoke_role::RevokeRole;
pub use view::{GroupView, MemberView, PolicyView, RoleView};

/// Who the roles, groups and policies of a request are for: a user or a
/// service account.
pub use access_domain::Principal;

/// The ports the access use cases need; `framework` picks the adapters.
#[derive(Clone)]
pub struct AccessPorts {
    pub policies: Arc<dyn PolicyRepository>,
    pub roles: Arc<dyn RoleRepository>,
    pub groups: Arc<dyn GroupRepository>,
    /// Which users and service accounts exist.
    pub principals: Arc<dyn KnownPrincipals>,
    /// The records of the changes that the repositories saved.
    pub changes: Arc<dyn ChangeLog>,
    /// What is stored, whether it counts or not.
    pub stored: Arc<dyn StoredGrants>,
    pub clock: Arc<dyn Clock>,
    /// Who may be an admin, if the settings list them (ADR 0183): the same
    /// that the [`PolicyAuthorizer`] has.
    pub admins: Option<Arc<Admins>>,
}

/// Every access use case, cloned into each transport (REST, GraphQL), and
/// the authorizer that `framework` gives to every module.
#[derive(Clone)]
pub struct AccessUseCases {
    /// The one that these use cases ask too.
    pub authorizer: Arc<dyn Authorizer>,
    pub install_built_ins: InstallBuiltIns,
    pub list_admins: ListAdmins,
    pub check_admin_role: CheckAdminRole,
    pub list_policies: ListPolicies,
    pub get_policy: GetPolicy,
    pub put_policy: PutPolicy,
    pub delete_policy: DeletePolicy,
    pub list_roles: ListRoles,
    pub put_role: PutRole,
    pub delete_role: DeleteRole,
    pub attach_role_policy: AttachRolePolicy,
    pub detach_role_policy: DetachRolePolicy,
    pub assign_role: AssignRole,
    pub revoke_role: RevokeRole,
    pub list_user_roles: ListUserRoles,
    pub list_groups: ListGroups,
    pub put_group: PutGroup,
    pub delete_group: DeleteGroup,
    pub list_group_members: ListGroupMembers,
    pub add_group_member: AddGroupMember,
    pub remove_group_member: RemoveGroupMember,
    pub assign_group_role: AssignGroupRole,
    pub revoke_group_role: RevokeGroupRole,
    pub attach_group_policy: AttachGroupPolicy,
    pub detach_group_policy: DetachGroupPolicy,
    pub list_user_groups: ListUserGroups,
    pub attach_user_policy: AttachUserPolicy,
    pub detach_user_policy: DetachUserPolicy,
    pub list_user_policies: ListUserPolicies,
    pub list_changes: ListChanges,
}

impl AccessUseCases {
    /// The module's records of changes, for the audit module's one list of
    /// every module's (ADR 0047).
    pub fn change_records(&self) -> Arc<dyn ChangeRecords> {
        self.list_changes.records()
    }

    /// `authorizer` is a [`PolicyAuthorizer`] over the policies that `ports`
    /// change, or one that asks it, such as `framework`'s, which counts what it
    /// denies. `catalog` holds what every module declared about itself: the
    /// names policies may use, and the policies that ship with the code.
    pub fn new(authorizer: Arc<dyn Authorizer>, ports: AccessPorts, catalog: Catalog) -> Self {
        let AccessPorts {
            policies,
            roles,
            groups,
            principals,
            changes,
            stored,
            clock,
            admins,
        } = ports;
        let powers = Powers::new(&catalog);
        let catalog = Arc::new(catalog);
        Self {
            list_admins: ListAdmins::new(
                stored,
                principals.clone(),
                powers.clone(),
                admins.clone(),
            ),
            check_admin_role: CheckAdminRole::new(roles.clone(), policies.clone(), powers, admins),
            install_built_ins: InstallBuiltIns::new(
                catalog.clone(),
                policies.clone(),
                roles.clone(),
                changes.clone(),
                clock.clone(),
            ),
            list_policies: ListPolicies::new(authorizer.clone(), policies.clone()),
            get_policy: GetPolicy::new(authorizer.clone(), policies.clone()),
            put_policy: PutPolicy::new(
                authorizer.clone(),
                policies.clone(),
                catalog,
                clock.clone(),
            ),
            delete_policy: DeletePolicy::new(authorizer.clone(), policies.clone(), clock.clone()),
            list_roles: ListRoles::new(authorizer.clone(), roles.clone()),
            put_role: PutRole::new(authorizer.clone(), roles.clone(), clock.clone()),
            delete_role: DeleteRole::new(authorizer.clone(), roles.clone(), clock.clone()),
            attach_role_policy: AttachRolePolicy::new(
                authorizer.clone(),
                roles.clone(),
                policies.clone(),
                clock.clone(),
            ),
            detach_role_policy: DetachRolePolicy::new(
                authorizer.clone(),
                roles.clone(),
                policies.clone(),
                clock.clone(),
            ),
            assign_role: AssignRole::new(
                authorizer.clone(),
                roles.clone(),
                principals.clone(),
                clock.clone(),
            ),
            revoke_role: RevokeRole::new(authorizer.clone(), roles.clone(), clock.clone()),
            list_user_roles: ListUserRoles::new(
                authorizer.clone(),
                roles.clone(),
                principals.clone(),
            ),
            list_groups: ListGroups::new(authorizer.clone(), groups.clone()),
            put_group: PutGroup::new(authorizer.clone(), groups.clone(), clock.clone()),
            delete_group: DeleteGroup::new(authorizer.clone(), groups.clone(), clock.clone()),
            list_group_members: ListGroupMembers::new(authorizer.clone(), groups.clone()),
            add_group_member: AddGroupMember::new(
                authorizer.clone(),
                groups.clone(),
                principals.clone(),
                clock.clone(),
            ),
            remove_group_member: RemoveGroupMember::new(
                authorizer.clone(),
                groups.clone(),
                clock.clone(),
            ),
            assign_group_role: AssignGroupRole::new(
                authorizer.clone(),
                groups.clone(),
                roles.clone(),
                clock.clone(),
            ),
            revoke_group_role: RevokeGroupRole::new(
                authorizer.clone(),
                groups.clone(),
                roles,
                clock.clone(),
            ),
            attach_group_policy: AttachGroupPolicy::new(
                authorizer.clone(),
                groups.clone(),
                policies.clone(),
                clock.clone(),
            ),
            detach_group_policy: DetachGroupPolicy::new(
                authorizer.clone(),
                groups.clone(),
                policies.clone(),
                clock.clone(),
            ),
            list_user_groups: ListUserGroups::new(authorizer.clone(), groups, principals.clone()),
            attach_user_policy: AttachUserPolicy::new(
                authorizer.clone(),
                policies.clone(),
                principals.clone(),
                clock.clone(),
            ),
            detach_user_policy: DetachUserPolicy::new(
                authorizer.clone(),
                policies.clone(),
                principals.clone(),
                clock,
            ),
            list_user_policies: ListUserPolicies::new(authorizer.clone(), policies, principals),
            list_changes: ListChanges::new(authorizer.clone(), changes),
            authorizer,
        }
    }
}

/// Test doubles and a harness shared by the use-case tests. They use the
/// real authorizer and policies, over the in-memory store.
#[cfg(test)]
mod testing {
    use std::sync::{Arc, Mutex, PoisonError};

    use access_domain::{
        Admins, Catalog, KnownPrincipals, PolicySource, Principal, RoleName, RoleRepository,
        Shipped, authorization::MODULE_ACCESS,
    };
    use access_infrastructure::InMemoryAccessStore;
    use async_trait::async_trait;
    use kernel::{
        AccessRequest, Action, Actor, AppError, Change, Clock, ConditionKey, Decision, FixedClock,
        ModuleAccess, ResourceType, SystemClock, Timestamp,
    };
    use serde_json::Value;
    use uuid::Uuid;

    use crate::{AccessPorts, AccessUseCases, PolicyAuthorizer, PolicyView, PutPolicyInput};

    pub const GET_ORDER: Action = Action::new("orders:GetOrder");
    pub const CANCEL_ORDER: Action = Action::new("orders:CancelOrder");
    pub const CUSTOMER_ID: ConditionKey = ConditionKey::new("orders:CustomerId");

    /// Stand-ins for the users and orders modules: the access module's own
    /// policies name users, and the tests name orders.
    const USERS: ModuleAccess = ModuleAccess {
        module: "users",
        actions: &[Action::new("users:GetUser")],
        resource_types: &[ResourceType::new("user")],
        condition_keys: &[],
        policies: &[],
        revision: 1,
        retired_policies: &[],
    };
    const ORDERS: ModuleAccess = ModuleAccess {
        module: "orders",
        actions: &[GET_ORDER, CANCEL_ORDER],
        resource_types: &[ResourceType::new("order")],
        condition_keys: &[CUSTOMER_ID],
        policies: &[],
        revision: 1,
        retired_policies: &[],
    };

    /// The record of a change that a test makes on the store itself, as the
    /// system.
    pub fn by_system() -> Change {
        Change::new(
            &Actor::system(),
            Action::new("access:Test"),
            "urn:bento::access:test/*",
            SystemClock.now(),
        )
    }

    /// The modules of the tests, plus `extra`.
    pub fn modules_with(extra: ModuleAccess) -> [ModuleAccess; 4] {
        [MODULE_ACCESS, USERS, ORDERS, extra]
    }

    /// The catalog of the tests, plus `extra`.
    pub fn catalog_with(extra: ModuleAccess) -> Catalog {
        Catalog::new(modules_with(extra)).expect("a valid catalog")
    }

    /// Knows the users and service accounts it was told about.
    #[derive(Default)]
    pub struct Principals(Mutex<Vec<Principal>>);

    impl Principals {
        fn add(&self, principal: Principal) {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(principal);
        }
    }

    #[async_trait]
    impl KnownPrincipals for Principals {
        async fn find(&self, id: Uuid) -> Result<Option<Principal>, AppError> {
            Ok(self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .copied()
                .find(|principal| principal.id() == id))
        }

        async fn find_all(&self, ids: &[Uuid]) -> Result<Vec<Principal>, AppError> {
            let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let known = known.iter().copied();
            Ok(known
                .filter(|principal| ids.contains(&principal.id()))
                .collect())
        }
    }

    /// The access use cases over an in-memory store, with the built-in
    /// roles and policies installed.
    pub struct Harness {
        pub store: InMemoryAccessStore,
        pub use_cases: AccessUseCases,
        principals: Arc<Principals>,
        catalog: Catalog,
        now: Timestamp,
    }

    impl Harness {
        pub async fn new() -> Self {
            let catalog = Catalog::new([MODULE_ACCESS, USERS, ORDERS]).expect("a valid catalog");
            Self::over(
                InMemoryAccessStore::default(),
                Arc::default(),
                catalog,
                None,
            )
            .await
        }

        /// The same for a deployment with tenants, whose modules are access
        /// and `others`.
        pub async fn with_tenants(others: impl IntoIterator<Item = ModuleAccess>) -> Self {
            let modules = [MODULE_ACCESS].into_iter().chain(others);
            let catalog = Catalog::new(modules).expect("a valid catalog");
            let catalog = catalog.with_tenants();
            let shipped = Shipped::new(&catalog).expect("valid policies");
            let store = InMemoryAccessStore::default().with_tenants(Arc::new(shipped));
            Self::over(store, Arc::default(), catalog, None).await
        }

        /// The same people and policies, once the server started again with
        /// `listed` as the list of who may be an admin.
        pub async fn with_admins(&self, listed: &[&Actor]) -> Self {
            let listed = listed.iter().map(|actor| {
                let id = actor.principal_id();
                id.expect("a principal")
            });
            let listed = Some(listed.collect());
            let (store, principals) = (self.store.clone(), self.principals.clone());
            Self::over(store, principals, self.catalog.clone(), listed).await
        }

        async fn over(
            store: InMemoryAccessStore,
            principals: Arc<Principals>,
            catalog: Catalog,
            listed: Option<Vec<Uuid>>,
        ) -> Self {
            let now = Timestamp::parse_from_rfc3339("2026-12-04T09:00:00Z").expect("a valid time");
            let clock = Arc::new(FixedClock(now));
            let admins = listed.map(|listed| Arc::new(Admins::new(listed, &catalog)));
            let authorizer = PolicyAuthorizer::new(Arc::new(store.clone()), clock.clone())
                .with_admins(admins.clone())
                .with_tenants(Arc::new(catalog.clone()));
            let ports = AccessPorts {
                policies: Arc::new(store.clone()),
                roles: Arc::new(store.clone()),
                groups: Arc::new(store.clone()),
                principals: principals.clone(),
                changes: Arc::new(store.clone()),
                stored: Arc::new(store.clone()),
                clock,
                admins,
            };
            let use_cases = AccessUseCases::new(Arc::new(authorizer), ports, catalog.clone());
            use_cases
                .install_built_ins
                .execute()
                .await
                .expect("install the built-ins");
            Self {
                store,
                use_cases,
                principals,
                catalog,
                now,
            }
        }

        /// The use case that lists the admins, which looks them up in
        /// `principals`.
        pub fn list_admins_of(&self, principals: Arc<dyn KnownPrincipals>) -> crate::ListAdmins {
            let stored = Arc::new(self.store.clone());
            let powers = access_domain::Powers::new(&self.catalog);
            crate::ListAdmins::new(stored, principals, powers, None)
        }

        /// The time on the use cases' clock.
        pub fn now(&self) -> Timestamp {
            self.now
        }

        /// A signed-in user who exists and was given `roles`.
        pub async fn user_with(&self, roles: &[&str]) -> Actor {
            let id = Uuid::now_v7();
            self.given(Principal::User(id), roles).await;
            Actor::user(id)
        }

        /// A service account that exists and was given `roles`.
        pub async fn service_account_with(&self, roles: &[&str]) -> Actor {
            let id = Uuid::now_v7();
            self.given(Principal::ServiceAccount(id), roles).await;
            Actor::service_account(id)
        }

        /// A user who has the id of `actor`, a service account, as only SQL
        /// can bring one about.
        pub fn user_with_the_id_of(&self, actor: &Actor) {
            let id = actor.principal_id().expect("a principal");
            self.principals.add(Principal::User(id));
        }

        async fn given(&self, principal: Principal, roles: &[&str]) {
            self.principals.add(principal);
            for role in roles {
                self.use_cases
                    .assign_role
                    .execute(&Actor::system(), principal, role)
                    .await
                    .expect("assign the role");
            }
        }

        /// A signed-in user who exists and is a member of `groups`.
        pub async fn member_of(&self, groups: &[&str]) -> Actor {
            let user = self.user_with(&[]).await;
            let id = user.user_id().expect("a user");
            for group in groups {
                self.use_cases
                    .add_group_member
                    .execute(&Actor::system(), group, id)
                    .await
                    .expect("add the member");
            }
            user
        }

        /// Creates a group, as the system, with `roles` and `policies`.
        pub async fn group(&self, name: &str, roles: &[&str], policies: &[&str]) {
            let system = Actor::system();
            self.use_cases
                .put_group
                .execute(&system, name, "")
                .await
                .expect("put the group");
            for role in roles {
                self.use_cases
                    .assign_group_role
                    .execute(&system, name, role)
                    .await
                    .expect("give the group a role");
            }
            for policy in policies {
                self.use_cases
                    .attach_group_policy
                    .execute(&system, name, policy)
                    .await
                    .expect("attach the policy to the group");
            }
        }

        /// Attaches a policy to the user or service account, as the system.
        pub async fn attach_to_user(&self, actor: &Actor, policy: &str) {
            let principal = Principal::of(actor).expect("a principal");
            self.use_cases
                .attach_user_policy
                .execute(&Actor::system(), principal, policy)
                .await
                .expect("attach the policy");
        }

        /// Every role the authorizer finds the actor holds, implicit ones
        /// and those of its groups included, by name.
        pub async fn roles_of(&self, actor: &Actor) -> Vec<String> {
            let principal = Principal::of(actor);
            let implicit = principal.map_or_else(RoleName::anonymous, Principal::implicit_role);
            self.store
                .policies_for(principal.map(Principal::id), &implicit)
                .await
                .expect("the caller's policies")
                .roles
                .iter()
                .map(ToString::to_string)
                .collect()
        }

        /// Whether the authorizer allows `request` to `actor`, for one thing and
        /// for an item of a list alike.
        pub async fn allows(&self, actor: &Actor, request: &AccessRequest) -> bool {
            let authorizer = &self.use_cases.authorizer;
            let decision = authorizer.decide(actor, request).await;
            let allows = decision.expect("a decision") == Decision::Allow;
            let item = std::slice::from_ref(request);
            let listed = match authorizer.authorize_first(actor, request).await {
                Ok(permissions) => permissions.authorize_each(item).await.is_ok(),
                Err(_) => false,
            };
            assert_eq!(listed, allows, "a list decides otherwise");
            allows
        }

        /// Creates or replaces a policy, as the system.
        pub async fn put_policy(&self, name: &str, document: Value) -> PolicyView {
            self.put_policy_as(&Actor::system(), name, document).await
        }

        /// Creates or replaces a policy, as `actor`.
        pub async fn put_policy_as(
            &self,
            actor: &Actor,
            name: &str,
            document: Value,
        ) -> PolicyView {
            let input = PutPolicyInput {
                description: String::new(),
                document,
            };
            self.use_cases
                .put_policy
                .execute(actor, name, input)
                .await
                .expect("put the policy")
        }

        pub async fn get_policy(&self, name: &str) -> PolicyView {
            self.use_cases
                .get_policy
                .execute(&Actor::system(), name)
                .await
                .expect("get the policy")
        }

        /// Every stored role.
        pub async fn roles(&self) -> Vec<access_domain::Role> {
            RoleRepository::list(&self.store)
                .await
                .expect("list the roles")
        }

        /// The names of the policies attached to `role`.
        pub async fn policies_of(&self, role: &str) -> Vec<String> {
            self.roles()
                .await
                .iter()
                .find(|candidate| candidate.name().as_str() == role)
                .map(|role| role.policies().iter().map(ToString::to_string).collect())
                .unwrap_or_default()
        }
    }
}
