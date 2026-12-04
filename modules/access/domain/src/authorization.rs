//! What the access module tells itself and every other module: the actions
//! its own use cases ask about, the roles that ship with the code, and the
//! policies it ships (in `policies/`).

use kernel::{Action, BuiltInPolicy, ConditionKey, ModuleAccess};
use uuid::Uuid;

pub const LIST_POLICIES: Action = Action::new("access:ListPolicies");
pub const GET_POLICY: Action = Action::new("access:GetPolicy");
pub const PUT_POLICY: Action = Action::new("access:PutPolicy");
pub const DELETE_POLICY: Action = Action::new("access:DeletePolicy");
pub const LIST_ROLES: Action = Action::new("access:ListRoles");
pub const PUT_ROLE: Action = Action::new("access:PutRole");
pub const DELETE_ROLE: Action = Action::new("access:DeleteRole");
pub const ATTACH_ROLE_POLICY: Action = Action::new("access:AttachRolePolicy");
pub const DETACH_ROLE_POLICY: Action = Action::new("access:DetachRolePolicy");
pub const ASSIGN_ROLE: Action = Action::new("access:AssignRole");
pub const REVOKE_ROLE: Action = Action::new("access:RevokeRole");
pub const LIST_USER_ROLES: Action = Action::new("access:ListUserRoles");

/// The policy that `access:AttachRolePolicy` and `access:DetachRolePolicy`
/// attach or detach, so that a policy can let someone hand out some
/// policies but not others.
pub const POLICY_NAME: ConditionKey = ConditionKey::new("access:PolicyName");

/// Every policy, for listing.
pub const ALL_POLICIES: &str = "access:policy/*";
/// Every role, for listing.
pub const ALL_ROLES: &str = "access:role/*";

/// `access:policy/<name>`.
pub fn policy(name: &str) -> String {
    format!("access:policy/{name}")
}

/// `access:role/<name>`: what assigning, revoking, attaching and detaching act on.
pub fn role(name: &str) -> String {
    format!("access:role/{name}")
}

/// `users:user/<id>`, the user as the users module names it: what
/// `access:ListUserRoles` acts on.
pub fn user(id: Uuid) -> String {
    format!("users:user/{id}")
}

/// A role that ships with the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltInRole {
    pub name: &'static str,
    pub description: &'static str,
}

/// The roles that ship with the code. Built-in policies attach to them
/// when first installed (see each module's `BuiltInPolicy::attach_to`).
pub const BUILT_IN_ROLES: &[BuiltInRole] = &[
    BuiltInRole {
        name: "admin",
        description: "Administrators: everything, through AdministratorAccess.",
    },
    BuiltInRole {
        name: "support",
        description: "Support staff: out of the box, reads any user and any order.",
    },
    BuiltInRole {
        name: "authenticated",
        description: "Every signed-in user holds it, without being given it.",
    },
    BuiltInRole {
        name: "anonymous",
        description: "Every caller without an access token holds it. Out of the box, it may \
                      only ask which features are on.",
    },
];

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "access",
    actions: &[
        LIST_POLICIES,
        GET_POLICY,
        PUT_POLICY,
        DELETE_POLICY,
        LIST_ROLES,
        PUT_ROLE,
        DELETE_ROLE,
        ATTACH_ROLE_POLICY,
        DETACH_ROLE_POLICY,
        ASSIGN_ROLE,
        REVOKE_ROLE,
        LIST_USER_ROLES,
    ],
    resource_types: &["policy", "role"],
    condition_keys: &[POLICY_NAME],
    policies: &[
        BuiltInPolicy {
            name: "AdministratorAccess",
            description: "Everything, everywhere.",
            document: include_str!("../policies/AdministratorAccess.json"),
            attach_to: &["admin"],
        },
        BuiltInPolicy {
            name: "AccessReadOnlyAccess",
            description: "See every policy, every role and who holds them.",
            document: include_str!("../policies/AccessReadOnlyAccess.json"),
            attach_to: &[],
        },
        BuiltInPolicy {
            name: "AccessSelfService",
            description: "See the roles you were given.",
            document: include_str!("../policies/AccessSelfService.json"),
            attach_to: &["authenticated"],
        },
    ],
};
