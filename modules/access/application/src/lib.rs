//! Access use cases, one file each, and [`PolicyAuthorizer`], the
//! `kernel::Authorizer` that every module asks.

mod add_group_member;
mod assign_group_role;
mod assign_role;
mod attach_group_policy;
mod attach_role_policy;
mod attach_user_policy;
mod authorizer;
mod delete_group;
mod delete_policy;
mod delete_role;
mod detach_group_policy;
mod detach_role_policy;
mod detach_user_policy;
mod get_policy;
mod install_built_ins;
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
    Catalog, GroupRepository, KnownUsers, PolicyRepository, PolicySource, RoleRepository,
};
use kernel::{Authorizer, Clock};

pub use add_group_member::AddGroupMember;
pub use assign_group_role::AssignGroupRole;
pub use assign_role::AssignRole;
pub use attach_group_policy::AttachGroupPolicy;
pub use attach_role_policy::AttachRolePolicy;
pub use attach_user_policy::AttachUserPolicy;
pub use authorizer::PolicyAuthorizer;
pub use delete_group::DeleteGroup;
pub use delete_policy::DeletePolicy;
pub use delete_role::DeleteRole;
pub use detach_group_policy::DetachGroupPolicy;
pub use detach_role_policy::DetachRolePolicy;
pub use detach_user_policy::DetachUserPolicy;
pub use get_policy::GetPolicy;
pub use install_built_ins::{InstallBuiltIns, InstalledBuiltIns};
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

/// The ports the access use cases need; `server` picks the adapters.
#[derive(Clone)]
pub struct AccessPorts {
    pub policies: Arc<dyn PolicyRepository>,
    pub roles: Arc<dyn RoleRepository>,
    pub groups: Arc<dyn GroupRepository>,
    /// What the authorizer reads on every request.
    pub source: Arc<dyn PolicySource>,
    pub users: Arc<dyn KnownUsers>,
    pub clock: Arc<dyn Clock>,
}

/// Every access use case, cloned into each transport (REST, GraphQL), and
/// the authorizer that `server` gives to every module.
#[derive(Clone)]
pub struct AccessUseCases {
    /// A [`PolicyAuthorizer`] over the ports' policy source.
    pub authorizer: Arc<dyn Authorizer>,
    pub install_built_ins: InstallBuiltIns,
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
}

impl AccessUseCases {
    /// `catalog` holds what every module declared about itself: the names
    /// policies may use, and the policies that ship with the code.
    pub fn new(ports: AccessPorts, catalog: Catalog) -> Self {
        let AccessPorts {
            policies,
            roles,
            groups,
            source,
            users,
            clock,
        } = ports;
        let catalog = Arc::new(catalog);
        let authorizer: Arc<dyn Authorizer> =
            Arc::new(PolicyAuthorizer::new(source, clock.clone()));
        Self {
            install_built_ins: InstallBuiltIns::new(
                catalog.clone(),
                policies.clone(),
                roles.clone(),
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
            delete_policy: DeletePolicy::new(authorizer.clone(), policies.clone()),
            list_roles: ListRoles::new(authorizer.clone(), roles.clone()),
            put_role: PutRole::new(authorizer.clone(), roles.clone()),
            delete_role: DeleteRole::new(authorizer.clone(), roles.clone()),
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
            ),
            assign_role: AssignRole::new(
                authorizer.clone(),
                roles.clone(),
                users.clone(),
                clock.clone(),
            ),
            revoke_role: RevokeRole::new(authorizer.clone(), roles.clone()),
            list_user_roles: ListUserRoles::new(authorizer.clone(), roles.clone()),
            list_groups: ListGroups::new(authorizer.clone(), groups.clone()),
            put_group: PutGroup::new(authorizer.clone(), groups.clone()),
            delete_group: DeleteGroup::new(authorizer.clone(), groups.clone()),
            list_group_members: ListGroupMembers::new(authorizer.clone(), groups.clone()),
            add_group_member: AddGroupMember::new(
                authorizer.clone(),
                groups.clone(),
                users.clone(),
                clock.clone(),
            ),
            remove_group_member: RemoveGroupMember::new(authorizer.clone(), groups.clone()),
            assign_group_role: AssignGroupRole::new(
                authorizer.clone(),
                groups.clone(),
                roles.clone(),
                clock.clone(),
            ),
            revoke_group_role: RevokeGroupRole::new(authorizer.clone(), groups.clone(), roles),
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
            ),
            list_user_groups: ListUserGroups::new(authorizer.clone(), groups),
            attach_user_policy: AttachUserPolicy::new(
                authorizer.clone(),
                policies.clone(),
                users,
                clock,
            ),
            detach_user_policy: DetachUserPolicy::new(authorizer.clone(), policies.clone()),
            list_user_policies: ListUserPolicies::new(authorizer.clone(), policies),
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
        Catalog, KnownUsers, PolicySource, RoleName, RoleRepository, authorization::MODULE_ACCESS,
    };
    use access_infrastructure::InMemoryAccessStore;
    use async_trait::async_trait;
    use chrono::DateTime;
    use kernel::{
        AccessRequest, Action, Actor, AppError, ConditionKey, Decision, FixedClock, ModuleAccess,
    };
    use serde_json::Value;
    use uuid::Uuid;

    use crate::{AccessPorts, AccessUseCases, PolicyView, PutPolicyInput};

    pub const GET_ORDER: Action = Action::new("orders:GetOrder");
    pub const CANCEL_ORDER: Action = Action::new("orders:CancelOrder");
    pub const CUSTOMER_ID: ConditionKey = ConditionKey::new("orders:CustomerId");

    /// Stand-ins for the users and orders modules: the access module's own
    /// policies name users, and the tests name orders.
    const USERS: ModuleAccess = ModuleAccess {
        module: "users",
        actions: &[Action::new("users:GetUser")],
        resource_types: &["user"],
        condition_keys: &[],
        policies: &[],
    };
    const ORDERS: ModuleAccess = ModuleAccess {
        module: "orders",
        actions: &[GET_ORDER, CANCEL_ORDER],
        resource_types: &["order"],
        condition_keys: &[CUSTOMER_ID],
        policies: &[],
    };

    /// The catalog of the tests, plus `extra`.
    pub fn catalog_with(extra: ModuleAccess) -> Catalog {
        Catalog::new([MODULE_ACCESS, USERS, ORDERS, extra]).expect("a valid catalog")
    }

    /// Knows the users it was told about.
    #[derive(Default)]
    pub struct Users(Mutex<Vec<Uuid>>);

    #[async_trait]
    impl KnownUsers for Users {
        async fn exists(&self, user_id: Uuid) -> Result<bool, AppError> {
            Ok(self
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&user_id))
        }
    }

    /// The access use cases over an in-memory store, with the built-in
    /// roles and policies installed.
    pub struct Harness {
        pub store: InMemoryAccessStore,
        pub use_cases: AccessUseCases,
        users: Arc<Users>,
    }

    impl Harness {
        pub async fn new() -> Self {
            let store = InMemoryAccessStore::default();
            let users = Arc::new(Users::default());
            let now = DateTime::parse_from_rfc3339("2026-12-04T09:00:00Z")
                .expect("a valid time")
                .to_utc();
            let ports = AccessPorts {
                policies: Arc::new(store.clone()),
                roles: Arc::new(store.clone()),
                groups: Arc::new(store.clone()),
                source: Arc::new(store.clone()),
                users: users.clone(),
                clock: Arc::new(FixedClock(now)),
            };
            let catalog = Catalog::new([MODULE_ACCESS, USERS, ORDERS]).expect("a valid catalog");
            let use_cases = AccessUseCases::new(ports, catalog);
            use_cases
                .install_built_ins
                .execute()
                .await
                .expect("install the built-ins");
            Self {
                store,
                use_cases,
                users,
            }
        }

        /// A signed-in user who exists and was given `roles`.
        pub async fn user_with(&self, roles: &[&str]) -> Actor {
            let id = Uuid::now_v7();
            self.users
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(id);
            for role in roles {
                self.use_cases
                    .assign_role
                    .execute(&Actor::system(), id, role)
                    .await
                    .expect("assign the role");
            }
            Actor::user(id)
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

        /// Attaches a policy to the user, as the system.
        pub async fn attach_to_user(&self, user: &Actor, policy: &str) {
            self.use_cases
                .attach_user_policy
                .execute(&Actor::system(), user.user_id().expect("a user"), policy)
                .await
                .expect("attach the policy to the user");
        }

        /// Every role the authorizer finds the user holds, implicit ones
        /// and those of their groups included, by name.
        pub async fn roles_of(&self, user: &Actor) -> Vec<String> {
            self.store
                .policies_for(user.user_id(), &RoleName::authenticated())
                .await
                .expect("the user's policies")
                .roles
                .iter()
                .map(ToString::to_string)
                .collect()
        }

        /// Whether the authorizer allows `request` to `actor`.
        pub async fn allows(&self, actor: &Actor, request: &AccessRequest) -> bool {
            self.use_cases
                .authorizer
                .decide(actor, request)
                .await
                .expect("a decision")
                == Decision::Allow
        }

        /// Creates or replaces a policy, as the system.
        pub async fn put_policy(&self, name: &str, document: Value) -> PolicyView {
            let input = PutPolicyInput {
                description: String::new(),
                document,
            };
            self.use_cases
                .put_policy
                .execute(&Actor::system(), name, input)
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
