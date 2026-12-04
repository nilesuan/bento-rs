use std::sync::Arc;

use async_trait::async_trait;
use kernel::AppError;
use orders_domain::{CustomerDirectory, CustomerId};
use users_contracts::UserDirectory;

/// Answers the orders domain's [`CustomerDirectory`] port with the users
/// module's public contract. This adapter is the only place where the orders
/// module touches the users module.
#[derive(Clone)]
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
    async fn exists(&self, id: CustomerId) -> Result<bool, AppError> {
        Ok(self.users.find_user(id.as_uuid()).await?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use users_contracts::UserSummary;
    use uuid::Uuid;

    use super::*;

    struct OneUser(Uuid);

    #[async_trait]
    impl UserDirectory for OneUser {
        async fn find_user(&self, id: Uuid) -> Result<Option<UserSummary>, AppError> {
            Ok((id == self.0).then(|| UserSummary {
                id,
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
            }))
        }

        async fn find_user_by_email(&self, _email: &str) -> Result<Option<UserSummary>, AppError> {
            Ok(None)
        }
    }

    #[tokio::test]
    async fn a_customer_exists_when_the_user_does() {
        let user_id = Uuid::now_v7();
        let customers = UsersCustomerDirectory::new(Arc::new(OneUser(user_id)));

        assert!(
            customers
                .exists(CustomerId::from_uuid(user_id))
                .await
                .unwrap()
        );
        assert!(
            !customers
                .exists(CustomerId::from_uuid(Uuid::now_v7()))
                .await
                .unwrap()
        );
    }
}
