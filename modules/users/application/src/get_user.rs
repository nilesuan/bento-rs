use std::sync::Arc;

use kernel::AppError;
use users_domain::{UserError, UserId, UserRepository};
use uuid::Uuid;

use crate::UserView;

/// Fetches one user. Fails with `users.not_found` if there is none.
#[derive(Clone)]
pub struct GetUser {
    users: Arc<dyn UserRepository>,
}

impl GetUser {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }

    pub async fn execute(&self, id: Uuid) -> Result<UserView, AppError> {
        self.users
            .find_by_id(UserId::from_uuid(id))
            .await?
            .map(|user| UserView::from(&user))
            .ok_or_else(|| UserError::NotFound.into())
    }
}
