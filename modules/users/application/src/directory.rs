use std::sync::Arc;

use async_trait::async_trait;
use kernel::AppError;
use users_contracts::{UserDirectory, UserSummary};
use users_domain::{UserId, UserRepository};
use uuid::Uuid;

/// The users module's implementation of its public contract,
/// [`UserDirectory`]. `server` passes it to the modules that need it.
#[derive(Clone)]
pub struct UserDirectoryService {
    users: Arc<dyn UserRepository>,
}

impl UserDirectoryService {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }
}

#[async_trait]
impl UserDirectory for UserDirectoryService {
    async fn find_user(&self, id: Uuid) -> Result<Option<UserSummary>, AppError> {
        let user = self.users.find_by_id(UserId::from_uuid(id)).await?;
        Ok(user.map(|user| UserSummary {
            id: user.id().as_uuid(),
            email: user.email().as_str().to_owned(),
            name: user.name().as_str().to_owned(),
        }))
    }
}
