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
/// What makes a role or a policy, or changes what it says. A start records
/// one of these for each built-in that it makes or brings in step.
pub const PUTS: [Action; 2] = [PUT_POLICY, PUT_ROLE];
pub const ATTACH_ROLE_POLICY: Action = Action::new("access:AttachRolePolicy");
pub const DETACH_ROLE_POLICY: Action = Action::new("access:DetachRolePolicy");
pub const ASSIGN_ROLE: Action = Action::new("access:AssignRole");
pub const REVOKE_ROLE: Action = Action::new("access:RevokeRole");
/// Giving a role to a group reaches every member, those who join later
/// included, so it is an action of its own: a policy that lets someone give
/// a role to users does not let them give it to a group.
pub const ASSIGN_GROUP_ROLE: Action = Action::new("access:AssignGroupRole");
pub const REVOKE_GROUP_ROLE: Action = Action::new("access:RevokeGroupRole");
pub const LIST_USER_ROLES: Action = Action::new("access:ListUserRoles");
pub const LIST_GROUPS: Action = Action::new("access:ListGroups");
pub const PUT_GROUP: Action = Action::new("access:PutGroup");
pub const DELETE_GROUP: Action = Action::new("access:DeleteGroup");
pub const LIST_GROUP_MEMBERS: Action = Action::new("access:ListGroupMembers");
pub const ADD_GROUP_MEMBER: Action = Action::new("access:AddGroupMember");
pub const REMOVE_GROUP_MEMBER: Action = Action::new("access:RemoveGroupMember");
pub const ATTACH_GROUP_POLICY: Action = Action::new("access:AttachGroupPolicy");
pub const DETACH_GROUP_POLICY: Action = Action::new("access:DetachGroupPolicy");
pub const LIST_USER_GROUPS: Action = Action::new("access:ListUserGroups");
pub const ATTACH_USER_POLICY: Action = Action::new("access:AttachUserPolicy");
pub const DETACH_USER_POLICY: Action = Action::new("access:DetachUserPolicy");
pub const LIST_USER_POLICIES: Action = Action::new("access:ListUserPolicies");
/// Reading who changed policies, roles and groups, and what principals
/// hold (ADR 0041). Only `AdministratorAccess` allows it out of the box: the
/// records name every principal that holds anything.
pub const LIST_CHANGES: Action = Action::new("access:ListChanges");

/// The policy that an `access:Attach…Policy` or `access:Detach…Policy`
/// request attaches or detaches, so that a policy can let someone hand out
/// some policies but not others.
pub const POLICY_NAME: ConditionKey = ConditionKey::new("access:PolicyName");

/// The group that `access:AssignGroupRole` gives a role to, or
/// `access:RevokeGroupRole` takes it from, so that a policy can name the
/// groups someone may give a role to.
pub const GROUP_NAME: ConditionKey = ConditionKey::new("access:GroupName");

/// Every policy, for listing.
pub const ALL_POLICIES: &str = kernel::urn!("access", "policy", "*");
/// Every role, for listing.
pub const ALL_ROLES: &str = kernel::urn!("access", "role", "*");
/// Every group, for listing.
pub const ALL_GROUPS: &str = kernel::urn!("access", "group", "*");
/// Every record of a change, for listing.
pub const ALL_CHANGES: &str = kernel::urn!("access", "change", "*");

/// `urn:bento::access:policy/<name>`.
pub fn policy(name: &str) -> String {
    kernel::urn("access", "policy", name)
}

/// `urn:bento::access:role/<name>`: what assigning, revoking, attaching and detaching act on.
pub fn role(name: &str) -> String {
    kernel::urn("access", "role", name)
}

/// `urn:bento::access:group/<name>`: what changing a group, its members and its
/// policies act on.
pub fn group(name: &str) -> String {
    kernel::urn("access", "group", name)
}

/// `urn:bento::users:user/<id>`, the user as the users module names it: what listing
/// a user's roles, groups and policies, and attaching policies to the user,
/// act on.
pub fn user(id: Uuid) -> String {
    kernel::urn("users", "user", id)
}

/// `urn:bento::identity:service-account/<id>`, the service account as the identity
/// module names it: what the same actions act on for a service account.
pub fn service_account(id: Uuid) -> String {
    kernel::urn("identity", "service-account", id)
}

/// A role that ships with the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltInRole {
    pub name: &'static str,
    pub description: &'static str,
}

/// The built-in roles that the code no longer ships, by name, never to be
/// reused: `InstallBuiltIns` keeps each as an ordinary role. A built-in role
/// that is neither shipped nor retired, such as one a newer release made, is
/// left as it is.
pub const RETIRED_ROLES: &[&str] = &[];

/// The roles that ship with the code. Built-in policies attach to them
/// when first installed (see each module's `BuiltInPolicy::attach_to`).
/// The revision of [`MODULE_ACCESS`] is theirs too: it goes up by one
/// whenever one of them is added, changed or retired.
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
    BuiltInRole {
        name: "service",
        description: "Every service account holds it, without being given it. Out of the box, \
                      it may only see itself, rotate its own client secrets, and ask which \
                      features are on.",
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
        ASSIGN_GROUP_ROLE,
        REVOKE_GROUP_ROLE,
        LIST_GROUPS,
        PUT_GROUP,
        DELETE_GROUP,
        LIST_GROUP_MEMBERS,
        ADD_GROUP_MEMBER,
        REMOVE_GROUP_MEMBER,
        ATTACH_GROUP_POLICY,
        DETACH_GROUP_POLICY,
        LIST_USER_GROUPS,
        ATTACH_USER_POLICY,
        DETACH_USER_POLICY,
        LIST_USER_POLICIES,
        LIST_CHANGES,
    ],
    resource_types: &["policy", "role", "group", "change"],
    condition_keys: &[POLICY_NAME, GROUP_NAME],
    policies: &[
        BuiltInPolicy {
            name: "AdministratorAccess",
            description: "Everything, everywhere.",
            document: include_str!("../policies/AdministratorAccess.json"),
            attach_to: &["admin"],
        },
        BuiltInPolicy {
            name: "AccessReadOnlyAccess",
            description: "See every policy, role and group, and who holds them.",
            document: include_str!("../policies/AccessReadOnlyAccess.json"),
            attach_to: &[],
        },
        BuiltInPolicy {
            name: "AccessSelfService",
            description: "See the roles, groups and policies you were given.",
            document: include_str!("../policies/AccessSelfService.json"),
            attach_to: &["authenticated"],
        },
    ],
    revision: 1,
    retired_policies: &[],
};
