//! Users use cases, one file each, the handlers of the module's jobs, and
//! the records of the users that were deleted or corrected, for the audit
//! module.
//!
//! A use case takes its ports as `Arc<dyn Trait>` and is built once, by the
//! composition root (`framework`), which decides what implements each port.

mod change_records;
mod correct_user;
mod delete_ended_erasures;
mod delete_user;
mod directory;
mod erase_user_data;
mod get_user;
mod list_users;
mod register_user;
mod view;

use std::{sync::Arc, time::Duration};

use kernel::{Authorizer, ChangeRecords, Clock, JobHandler, JobKind, Jobs};
use users_domain::{
    ChangeLog, Erasures, ServiceAccounts, UserRepository, UserSessions, jobs::ERASE_USER_DATA,
};

use crate::change_records::Records;

pub use correct_user::{CorrectUser, CorrectUserInput};
pub use delete_ended_erasures::DeleteEndedErasures;
pub use delete_user::DeleteUser;
pub use directory::{UserDirectoryService, UserRegistryService};
pub use erase_user_data::{EndSessions, EraseAccount, EraseUserData, OwnSteps, UserErasers};
pub use get_user::GetUser;
pub use list_users::ListUsers;
pub use register_user::{RegisterUser, RegisterUserInput};
pub use view::UserView;

/// Every users use case, cloned into each transport (REST, GraphQL).
///
/// `register_user` is not exposed by the users api: people sign up through
/// the identity module, which calls it through [`UserRegistryService`].
/// Nor is `correct_user`, which `framework`'s `users correct` command calls.
/// `delete_ended_erasures` is the system's: `framework`'s sweep runs it.
#[derive(Clone)]
pub struct UsersUseCases {
    pub register_user: RegisterUser,
    pub get_user: GetUser,
    pub list_users: ListUsers,
    pub delete_user: DeleteUser,
    pub correct_user: CorrectUser,
    pub delete_ended_erasures: DeleteEndedErasures,
    users: Arc<dyn UserRepository>,
    changes: Arc<dyn ChangeLog>,
    erasures: Arc<dyn Erasures>,
    sessions: Arc<dyn UserSessions>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
    longest_run: Duration,
}

impl UsersUseCases {
    /// `authorizer` decides what each caller may do: the access module's,
    /// in the server. `changes` reads the records that `users` saves with
    /// each deletion and each correction. `erasures` keeps the users'
    /// erasures, under whose ids no account is made until a while after they
    /// have ended (ADR 0094): the same store as `users`, in the server.
    /// `service_accounts` tells the ids of programs, which are no person's:
    /// the identity module's, in the server, through a bridge.
    /// `sessions` ends a deleted user's sessions, in the request and in the
    /// erasure's job, and those of one who gets another address, with the
    /// links in their emails: the identity module's, in the server, through a
    /// bridge. `jobs` queues the module's jobs: the jobs module's, in the
    /// server. `longest_run` is the longest a request or a job may run: the
    /// erasure runs again once what was running when the account went has
    /// ended (ADR 0042), and the id stays refused as long after the erasure
    /// has ended (ADR 0094).
    // One argument for each port, and the longest run, which `framework` names.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        users: Arc<dyn UserRepository>,
        changes: Arc<dyn ChangeLog>,
        erasures: Arc<dyn Erasures>,
        service_accounts: Arc<dyn ServiceAccounts>,
        sessions: Arc<dyn UserSessions>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
        longest_run: Duration,
    ) -> Self {
        Self {
            register_user: RegisterUser::new(
                users.clone(),
                erasures.clone(),
                clock.clone(),
                longest_run,
            ),
            get_user: GetUser::new(authorizer.clone(), users.clone()),
            list_users: ListUsers::new(authorizer.clone(), users.clone()),
            correct_user: CorrectUser::new(
                authorizer.clone(),
                users.clone(),
                service_accounts.clone(),
                sessions.clone(),
                clock.clone(),
            ),
            delete_user: DeleteUser::new(
                authorizer,
                users.clone(),
                erasures.clone(),
                service_accounts,
                sessions.clone(),
                jobs.clone(),
                clock.clone(),
            ),
            delete_ended_erasures: DeleteEndedErasures::new(erasures.clone(), longest_run),
            users,
            changes,
            erasures,
            sessions,
            jobs,
            clock,
            longest_run,
        }
    }

    /// The records of the users that were deleted or corrected: `framework`
    /// gives them to the audit module, for admins' one list of changes
    /// (ADR 0047).
    pub fn change_records(&self) -> Arc<dyn ChangeRecords> {
        Arc::new(Records(self.changes.clone()))
    }

    /// What ends the user's sessions and deletes the account when a deleted
    /// user's data is erased: `framework` bounds each step as it bounds the
    /// modules' erasers, and gives them back to
    /// [`job_handlers`](Self::job_handlers).
    pub fn own_steps(&self) -> OwnSteps {
        OwnSteps {
            sessions: Arc::new(EndSessions::new(self.sessions.clone())),
            account: Arc::new(EraseAccount::new(self.users.clone(), self.clock.clone())),
        }
    }

    /// The handler of each kind of job the module runs, as
    /// `users_domain::jobs::JOBS` lists them: `framework` gives them to the
    /// worker. `own` ends the user's sessions and deletes the account first:
    /// the [`own_steps`](Self::own_steps), bounded. `erasers` erase a
    /// deleted user's data in every module, and run in the order given:
    /// identity's first.
    pub fn job_handlers(
        &self,
        own: OwnSteps,
        erasers: UserErasers,
    ) -> Vec<(JobKind, Arc<dyn JobHandler>)> {
        vec![(
            ERASE_USER_DATA,
            Arc::new(EraseUserData::new(
                own,
                self.erasures.clone(),
                self.jobs.clone(),
                self.clock.clone(),
                erasers,
                self.longest_run,
            )),
        )]
    }
}

/// Test doubles shared by the use-case tests.
#[cfg(test)]
mod testing {
    use std::{collections::HashMap, sync::Mutex};

    use async_trait::async_trait;
    use kernel::{AppError, Clock, TimeDelta, Timestamp};
    use users_domain::{OfServiceAccount, ServiceAccounts, UserId, UserSessions};
    use uuid::Uuid;

    /// A clock that stands still until a test moves it on.
    pub struct ManualClock(Mutex<Timestamp>);

    impl ManualClock {
        pub fn at(at: Timestamp) -> Self {
            Self(Mutex::new(at))
        }

        pub fn advance(&self, by: TimeDelta) {
            *self.0.lock().unwrap() += by;
        }
    }

    impl Clock for ManualClock {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }

    /// The sessions of users: notes whose it ended, or, once
    /// [`down`](Self::down), ends none, as when the identity module cannot
    /// reach its list of revoked tokens.
    #[derive(Default)]
    pub struct Sessions {
        ended: Mutex<Vec<Uuid>>,
        ended_with_links: Mutex<Vec<Uuid>>,
        down: bool,
    }

    impl Sessions {
        pub fn down() -> Self {
            Self {
                down: true,
                ..Self::default()
            }
        }

        /// Whose sessions it ended, in order, as those of a deleted user.
        pub fn ended(&self) -> Vec<Uuid> {
            self.ended.lock().unwrap().clone()
        }

        /// Whose sessions and links in emails it ended, in order, as those of
        /// a user with another address.
        pub fn ended_with_links(&self) -> Vec<Uuid> {
            self.ended_with_links.lock().unwrap().clone()
        }

        fn note(&self, whose: &Mutex<Vec<Uuid>>, id: UserId) -> Result<(), AppError> {
            if self.down {
                return Err(AppError::internal("the sessions cannot be ended"));
            }
            whose.lock().unwrap().push(id.as_uuid());
            Ok(())
        }
    }

    #[async_trait]
    impl UserSessions for Sessions {
        async fn end_all(&self, id: UserId) -> Result<(), AppError> {
            self.note(&self.ended, id)
        }

        async fn end_with_links(&self, id: UserId) -> Result<(), AppError> {
            self.note(&self.ended_with_links, id)
        }
    }

    /// What there is of the service accounts with some ids, as a test has it.
    #[derive(Default)]
    pub struct Programs(Mutex<HashMap<Uuid, OfServiceAccount>>);

    impl Programs {
        pub fn set(&self, id: Uuid, there_is: OfServiceAccount) {
            self.0.lock().unwrap().insert(id, there_is);
        }
    }

    #[async_trait]
    impl ServiceAccounts for Programs {
        async fn with_id(&self, id: UserId) -> Result<OfServiceAccount, AppError> {
            let there_is = self.0.lock().unwrap().get(&id.as_uuid()).copied();
            Ok(there_is.unwrap_or(OfServiceAccount::Nothing))
        }
    }
}
