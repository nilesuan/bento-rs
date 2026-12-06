//! The orders module's ports, answered by other modules.

use std::sync::Arc;

use async_trait::async_trait;
use kernel::AppError;
use orders_domain::{CustomerDirectory, CustomerId};
use users_contracts::UserDirectory;

/// Orders' [`CustomerDirectory`], answered by the users module: a customer
/// is a user. `Modules::wire` puts the orders cache in front of it.
pub struct UsersCustomerDirectory {
    users: Arc<dyn UserDirectory>,
}

impl UsersCustomerDirectory {
    pub fn new(users: Arc<dyn UserDirectory>) -> Self {
        Self { users }
    }
}

#[async_trait]
impl CustomerDirectory for UsersCustomerDirectory {
    async fn admit(&self, id: CustomerId) -> Result<Option<kernel::UserPermit>, AppError> {
        self.users.admit(id.as_uuid()).await
    }

    async fn exists(&self, id: CustomerId) -> Result<bool, AppError> {
        Ok(self.users.find_user(id.as_uuid()).await?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::bridges::testing::Users;

    #[tokio::test]
    async fn a_customer_is_a_user_from_the_moment_they_sign_up() {
        let users = Users::default();
        let customers = UsersCustomerDirectory::new(users.directory.clone());
        let stranger = CustomerId::from_uuid(Uuid::now_v7());

        let ada = CustomerId::from_uuid(users.sign_up("ada@example.com").await);

        assert!(customers.exists(ada).await.unwrap());
        assert!(!customers.exists(stranger).await.unwrap());
    }
}
