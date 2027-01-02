use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use kernel::Timestamp;

use crate::{
    AccessError, Catalog, Policy, PolicyDocument, PolicyId, PolicyName, Role, RoleId, RoleName,
    authorization::BUILT_IN_ROLES,
};

/// The built-in roles and policies as this build ships them, and which are
/// attached to which. They hold in every tenant by the code, without a row of
/// the tenant's (ADR 0221): a tenant has one only for what its admin attached
/// to a built-in role, or took off it. So a tenant gets what a release brings
/// as soon as the release runs, and a start writes for the deployment alone.
#[derive(Debug, Clone, Default)]
pub struct Shipped {
    policies: BTreeMap<PolicyId, Arc<Policy>>,
    roles: BTreeMap<RoleId, ShippedRole>,
}

#[derive(Debug, Clone)]
struct ShippedRole {
    name: RoleName,
    policies: BTreeSet<PolicyId>,
}

impl Shipped {
    /// What `catalog` [installs](Catalog::installs). Fails if a module ships a
    /// policy that is none, or attaches one to no name of a role.
    pub fn new(catalog: &Catalog) -> Result<Self, AccessError> {
        let mut shipped = Self::default();
        for role in BUILT_IN_ROLES {
            shipped.role_called(role.name)?;
        }
        let modules = catalog.modules().iter();
        for module in modules.filter(|module| catalog.installs(module.module)) {
            for built_in in module.policies {
                let policy = Policy::built_in(
                    PolicyName::parse(built_in.name)?,
                    built_in.description,
                    PolicyDocument::parse(built_in.document)?,
                    module.revision,
                    // Only its row has the time when a start made it.
                    Timestamp::UNIX_EPOCH,
                )?;
                for role in built_in.attach_to {
                    shipped.role_called(role)?.policies.insert(policy.id());
                }
                shipped.policies.insert(policy.id(), Arc::new(policy));
            }
        }
        Ok(shipped)
    }

    fn role_called(&mut self, name: &str) -> Result<&mut ShippedRole, AccessError> {
        let name = RoleName::parse(name)?;
        let role = self.roles.entry(Role::built_in_id(&name));
        Ok(role.or_insert(ShippedRole {
            name,
            policies: BTreeSet::new(),
        }))
    }

    /// The ids and the names of the built-in roles.
    pub fn roles(&self) -> impl Iterator<Item = (RoleId, &RoleName)> {
        self.roles.iter().map(|(id, role)| (*id, &role.name))
    }

    /// The built-in policy `id`. None for one that this build does not ship,
    /// such as one that a newer release installed, and for an admin's.
    pub fn policy(&self, id: PolicyId) -> Option<&Arc<Policy>> {
        self.policies.get(&id)
    }

    /// The policies that ship with the built-in role `id`. None ship with an
    /// admin's.
    pub fn with_role(&self, id: RoleId) -> impl Iterator<Item = PolicyId> {
        let role = self.roles.get(&id);
        role.into_iter()
            .flat_map(|role| role.policies.iter().copied())
    }

    /// Whether `policy` ships with the role `role`.
    pub fn attaches(&self, role: RoleId, policy: PolicyId) -> bool {
        self.with_role(role).any(|shipped| shipped == policy)
    }
}

#[cfg(test)]
mod tests {
    use kernel::{BuiltInPolicy, ModuleAccess};

    use super::*;

    const SELF_SERVICE: BuiltInPolicy = BuiltInPolicy {
        name: "OrdersSelfService",
        description: "Your own orders.",
        document: r#"{ "Statement": { "Effect": "Allow", "Action": "*", "Resource": "*" } }"#,
        attach_to: &["authenticated", "service"],
    };

    const ORDERS: ModuleAccess = ModuleAccess {
        module: "orders",
        actions: &[],
        resource_types: &[],
        condition_keys: &[],
        policies: &[
            SELF_SERVICE,
            BuiltInPolicy {
                name: "OrdersFullAccess",
                attach_to: &[],
                ..SELF_SERVICE
            },
        ],
        revision: 3,
        retired_policies: &[],
    };

    fn role(name: &str) -> RoleId {
        Role::built_in_id(&RoleName::parse(name).unwrap())
    }

    fn policy(name: &str) -> PolicyId {
        Policy::built_in_id(&PolicyName::parse(name).unwrap())
    }

    #[test]
    fn has_each_built_in_policy_and_the_roles_that_it_ships_with() {
        let shipped = Shipped::new(&Catalog::new([ORDERS]).unwrap()).unwrap();
        let (own, full) = (policy("OrdersSelfService"), policy("OrdersFullAccess"));

        let found = shipped.policy(own).unwrap();
        assert_eq!(found.name().as_str(), "OrdersSelfService");
        assert_eq!(found.built_in_revision(), Some(3));
        assert!(found.is_built_in() && found.has_built_in_id());
        assert!(shipped.policy(full).is_some());
        assert!(shipped.policy(PolicyId::generate()).is_none());
        for holder in ["authenticated", "service"] {
            assert_eq!(Vec::from_iter(shipped.with_role(role(holder))), [own]);
            assert!(shipped.attaches(role(holder), own));
            assert!(!shipped.attaches(role(holder), full));
        }
        assert_eq!(shipped.with_role(role("admin")).count(), 0);
        assert_eq!(shipped.with_role(RoleId::generate()).count(), 0);
        // Those that nothing is attached to are there as well.
        let names: BTreeSet<&str> = shipped.roles().map(|(_, name)| name.as_str()).collect();
        let built_in: BTreeSet<&str> = BUILT_IN_ROLES.iter().map(|role| role.name).collect();
        assert_eq!(names, built_in);
        for (id, name) in shipped.roles() {
            assert_eq!(id, role(name.as_str()));
        }
    }

    #[test]
    fn has_nothing_of_a_module_whose_policies_are_not_installed() {
        let catalog = Catalog::new([ORDERS])
            .unwrap()
            .without_installing(["orders"]);

        let shipped = Shipped::new(&catalog).unwrap();

        assert!(shipped.policy(policy("OrdersSelfService")).is_none());
        assert_eq!(shipped.with_role(role("authenticated")).count(), 0);
    }
}
