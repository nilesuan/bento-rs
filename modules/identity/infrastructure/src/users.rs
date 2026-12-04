use std::sync::Arc;

use async_trait::async_trait;
use identity_domain::{Account, UserAccounts};
use kernel::AppError;
use users_contracts::{UserDirectory, UserRegistry, UserSummary};
use uuid::Uuid;

/// Answers the identity domain's [`UserAccounts`] port with the users
/// module's public contracts.
#[derive(Clone)]
pub struct UsersAccounts {
    directory: Arc<dyn UserDirectory>,
    registry: Arc<dyn UserRegistry>,
}

impl UsersAccounts {
    pub fn new(directory: Arc<dyn UserDirectory>, registry: Arc<dyn UserRegistry>) -> Self {
        Self {
            directory,
            registry,
        }
    }
}

fn account(user: UserSummary) -> Account {
    Account {
        id: user.id,
        email: user.email,
        name: user.name,
    }
}

#[async_trait]
impl UserAccounts for UsersAccounts {
    async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
        self.registry.register_user(email, name).await.map(account)
    }

    async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
        Ok(self.directory.find_user(id).await?.map(account))
    }

    async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
        Ok(self.directory.find_user_by_email(email).await?.map(account))
    }
}
