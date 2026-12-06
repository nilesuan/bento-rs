//! Users use cases, one file each, and the handlers of the module's jobs.
//!
//! A use case takes its ports as `Arc<dyn Trait>` and is built once, by the
//! composition root (`server`), which decides what implements each port.

mod delete_user;
mod directory;
mod erase_user_data;
mod get_user;
mod list_users;
mod register_user;
mod view;

use std::{sync::Arc, time::Duration};

use kernel::{Authorizer, Clock, JobHandler, JobKind, Jobs, UserEraser};
use users_domain::{UserRepository, jobs::ERASE_USER_DATA};

pub use delete_user::DeleteUser;
pub use directory::{UserDirectoryService, UserRegistryService};
pub use erase_user_data::{EraseAccount, EraseUserData, UserErasers};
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
    pub delete_user: DeleteUser,
    users: Arc<dyn UserRepository>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl UsersUseCases {
    /// `authorizer` decides what each caller may do: the access module's,
    /// in the server. `jobs` queues the module's jobs: the jobs module's,
    /// in the server.
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        users: Arc<dyn UserRepository>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            register_user: RegisterUser::new(users.clone(), clock.clone()),
            get_user: GetUser::new(authorizer.clone(), users.clone()),
            list_users: ListUsers::new(authorizer.clone(), users.clone()),
            delete_user: DeleteUser::new(authorizer, users.clone(), jobs.clone(), clock.clone()),
            users,
            jobs,
            clock,
        }
    }

    /// What deletes the account when a deleted user's data is erased:
    /// `server` bounds it as it bounds the modules' erasers, and gives it
    /// back to [`job_handlers`](Self::job_handlers).
    pub fn account_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(EraseAccount::new(self.users.clone()))
    }

    /// The handler of each kind of job the module runs, as
    /// `users_domain::jobs::JOBS` lists them: `server` gives them to the
    /// worker. `account` deletes the account first: the
    /// [`account_eraser`](Self::account_eraser), bounded. `erasers` erase a
    /// deleted user's data in every module, and run in the order given:
    /// identity's first. `longest_run` is the longest a request or a job may
    /// run: the erasure runs again once what was running when the account
    /// went has ended (ADR 0042).
    pub fn job_handlers(
        &self,
        account: Arc<dyn UserEraser>,
        erasers: UserErasers,
        longest_run: Duration,
    ) -> Vec<(JobKind, Arc<dyn JobHandler>)> {
        vec![(
            ERASE_USER_DATA,
            Arc::new(EraseUserData::new(
                account,
                self.jobs.clone(),
                self.clock.clone(),
                erasers,
                longest_run,
            )),
        )]
    }
}
