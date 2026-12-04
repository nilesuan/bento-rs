use std::sync::Arc;

use access_domain::KnownUsers;
use async_trait::async_trait;
use kernel::AppError;
use users_contracts::UserDirectory;
use uuid::Uuid;

/// Answers the access domain's [`KnownUsers`] port with the users module's
/// public contract.
#[derive(Clone)]
pub struct UsersKnownUsers {
    users: Arc<dyn UserDirectory>,
}

impl UsersKnownUsers {
    pub fn new(users: Arc<dyn UserDirectory>) -> Self {
        Self { users }
    }
}

#[async_trait]
impl KnownUsers for UsersKnownUsers {
    async fn exists(&self, user_id: Uuid) -> Result<bool, AppError> {
        Ok(self.users.find_user(user_id).await?.is_some())
    }
}
