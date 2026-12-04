//! Users use cases, one file each.
//!
//! A use case takes its ports as `Arc<dyn Trait>` and is built once, by the
//! composition root (`server`), which decides what implements each port.

mod directory;
mod get_user;
mod list_users;
mod register_user;
mod view;

use std::sync::Arc;

use kernel::Clock;
use users_domain::UserRepository;

pub use directory::{UserDirectoryService, UserRegistryService};
pub use get_user::GetUser;
pub use list_users::ListUsers;
pub use register_user::{RegisterUser, RegisterUserInput};
pub use view::UserView;

/// Every users use case, cloned into each transport (REST, GraphQL).
///
/// `register_user` is not exposed by the users api: people sign up through
/// the identity module, which calls it through [`UserRegistryService`].
#[derive(Clone)]
pub struct UsersUseCases {
    pub register_user: RegisterUser,
    pub get_user: GetUser,
    pub list_users: ListUsers,
}

impl UsersUseCases {
    pub fn new(users: Arc<dyn UserRepository>, clock: Arc<dyn Clock>) -> Self {
        Self {
            register_user: RegisterUser::new(users.clone(), clock),
            get_user: GetUser::new(users.clone()),
            list_users: ListUsers::new(users),
        }
    }
}
