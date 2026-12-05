//! What the users module asks the authorizer (`kernel::Authorizer`), and
//! the policies it ships, in `policies/`.
//!
//! Users read themselves through `UsersSelfService`, which is attached to
//! every signed-in user (`authenticated`); support staff read and list any
//! user through `UsersReadOnlyAccess`.

use kernel::{Action, BuiltInPolicy, ModuleAccess};
use uuid::Uuid;

pub const GET_USER: Action = Action::new("users:GetUser");
pub const LIST_USERS: Action = Action::new("users:ListUsers");

/// Every user: what listing acts on.
pub const ALL_USERS: &str = kernel::urn!("users", "user", "*");

/// `urn:bento::users:user/<id>`. `urn:bento::users:user/${principal:Id}` in a policy is the caller.
pub fn user(id: Uuid) -> String {
    kernel::urn("users", "user", id)
}

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "users",
    actions: &[GET_USER, LIST_USERS],
    resource_types: &["user"],
    condition_keys: &[],
    policies: &[
        BuiltInPolicy {
            name: "UsersSelfService",
            description: "Read yourself.",
            document: include_str!("../policies/UsersSelfService.json"),
            attach_to: &["authenticated"],
        },
        BuiltInPolicy {
            name: "UsersReadOnlyAccess",
            description: "Read and list any user.",
            document: include_str!("../policies/UsersReadOnlyAccess.json"),
            attach_to: &["support"],
        },
    ],
};
