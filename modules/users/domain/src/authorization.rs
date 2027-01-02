//! What the users module asks the authorizer (`kernel::Authorizer`), and
//! the policies it ships, in `policies/`.
//!
//! Users read themselves through `UsersSelfService`, which is attached to
//! every signed-in user (`authenticated`); support staff read and list any
//! user through `UsersReadOnlyAccess`. Deleting a user, which erases their
//! data in every module, is allowed by no built-in policy but
//! `AdministratorAccess`: not even to users themselves, since whoever held
//! a stolen access token could then erase the account. Nor is correcting
//! one, which no API offers: an operator does it, with a command.

use kernel::{Action, BuiltInPolicy, ModuleAccess, ResourceType};
use uuid::Uuid;

pub const GET_USER: Action = Action::new("users:GetUser");
pub const LIST_USERS: Action = Action::new("users:ListUsers");
/// Deleting a user, and so erasing what every module holds about them.
pub const DELETE_USER: Action = Action::new("users:DeleteUser");
/// Giving a user another address or another name.
pub const CORRECT_USER: Action = Action::new("users:CorrectUser");

/// Every user: what listing acts on.
pub const ALL_USERS: &str = kernel::urn!("users", "user", "*");

/// `urn:bento::users:user/<id>`. `urn:bento::users:user/${principal:Id}` in a policy is the caller.
pub fn user(id: Uuid) -> String {
    kernel::urn("users", "user", id)
}

pub const MODULE_ACCESS: ModuleAccess = ModuleAccess {
    module: "users",
    actions: &[GET_USER, LIST_USERS, DELETE_USER, CORRECT_USER],
    resource_types: &[ResourceType::new("user").of_the_deployment()],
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
    revision: 1,
    retired_policies: &[],
};
