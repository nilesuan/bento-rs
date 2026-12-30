//! Bridges: one module's port, answered by another module.
//!
//! Modules never depend on each other. When one needs something from
//! another, it declares a port in its own domain, in its own words, and the
//! module that has it publishes what it offers in its `contracts` crate.
//! Only this crate sees both, so the adapter between them lives here, one
//! file per module whose ports are answered: `users::IdentityUserSessions`
//! answers users' `UserSessions` with identity's `TokenRevocation` and
//! `SessionsAndLinks`. The bridges of a project's own module are in the file
//! that plugs it in.
//!
//! A bridge only translates and delegates: the rules, and the words of an
//! email, stay in the modules. Each one is tested here, against the real
//! module it calls, in memory. Removing a module means removing the bridges
//! that call it, or pointing its consumers' ports at something else.

pub mod access;
pub mod identity;
pub mod users;

/// The modules that bridges call, in memory.
#[cfg(test)]
mod testing {
    use std::sync::Arc;

    use kernel::SystemClock;
    use users_application::{RegisterUser, UserDirectoryService, UserRegistryService};
    use users_contracts::{UserDirectory, UserRegistry};
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    /// The users module, as bridges see it: through its contracts.
    pub struct Users {
        pub directory: Arc<dyn UserDirectory>,
        pub registry: Arc<dyn UserRegistry>,
    }

    impl Default for Users {
        fn default() -> Self {
            let users = Arc::new(InMemoryUserRepository::default());
            Self {
                directory: Arc::new(UserDirectoryService::new(users.clone())),
                registry: Arc::new(UserRegistryService::new(RegisterUser::new(
                    users.clone(),
                    users,
                    Arc::new(SystemClock),
                    std::time::Duration::from_secs(60),
                ))),
            }
        }
    }

    impl Users {
        /// Registers a user, as signing up does, and returns their id.
        pub async fn sign_up(&self, email: &str) -> Uuid {
            self.registry
                .register_user(email, "Ada Lovelace")
                .await
                .expect("a valid user")
                .id
        }
    }
}
