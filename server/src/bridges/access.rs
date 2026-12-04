//! The access module's ports, answered by other modules.

use std::sync::Arc;

use access_domain::KnownUsers;
use async_trait::async_trait;
use kernel::AppError;
use users_contracts::UserDirectory;
use uuid::Uuid;

/// Access's [`KnownUsers`], answered by the users module: roles can be
/// given to the users it has.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridges::testing::Users;

    #[tokio::test]
    async fn a_user_is_known_from_the_moment_they_sign_up() {
        let users = Users::default();
        let known = UsersKnownUsers::new(users.directory.clone());

        let ada = users.sign_up("ada@example.com").await;

        assert!(known.exists(ada).await.unwrap());
        assert!(!known.exists(Uuid::now_v7()).await.unwrap());
    }
}
