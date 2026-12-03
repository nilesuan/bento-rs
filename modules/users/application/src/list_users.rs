use std::sync::Arc;

use kernel::{AppError, PageRequest};
use users_domain::UserRepository;

use crate::UserView;

/// Lists users, oldest first.
#[derive(Clone)]
pub struct ListUsers {
    users: Arc<dyn UserRepository>,
}

impl ListUsers {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }

    pub async fn execute(&self, page: PageRequest) -> Result<Vec<UserView>, AppError> {
        let users = self.users.list(page).await?;
        Ok(users.iter().map(UserView::from).collect())
    }
}
