use std::sync::Arc;

use kernel::{Actor, AppError, PageRequest};
use users_domain::{UserRepository, permissions};

use crate::UserView;

/// Lists users, oldest first. Needs [`permissions::LIST_USERS`].
#[derive(Clone)]
pub struct ListUsers {
    users: Arc<dyn UserRepository>,
}

impl ListUsers {
    pub fn new(users: Arc<dyn UserRepository>) -> Self {
        Self { users }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        page: PageRequest,
    ) -> Result<Vec<UserView>, AppError> {
        actor.require(permissions::LIST_USERS)?;
        let users = self.users.list(page).await?;
        Ok(users.iter().map(UserView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use kernel::ErrorKind;
    use users_infrastructure::InMemoryUserRepository;
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn listing_users_needs_the_permission() {
        let list = ListUsers::new(Arc::new(InMemoryUserRepository::default()));
        let user = Actor::user(Uuid::now_v7(), Vec::<String>::new());
        let admin = Actor::user(Uuid::now_v7(), ["*"]);

        let err = list
            .execute(&user, PageRequest::default())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Forbidden);
        assert!(list.execute(&admin, PageRequest::default()).await.is_ok());
    }
}
