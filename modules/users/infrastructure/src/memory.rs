use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use kernel::{AppError, PageRequest};
use users_domain::{Email, User, UserError, UserId, UserRepository};

/// [`UserRepository`] kept in memory, for tests and for running the server
/// without a database. Behaves like [`PgUserRepository`](crate::PgUserRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryUserRepository {
    users: Arc<RwLock<Vec<User>>>,
}

#[async_trait]
impl UserRepository for InMemoryUserRepository {
    async fn insert(&self, user: &User) -> Result<(), AppError> {
        let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
        if users.iter().any(|existing| existing.id() == user.id()) {
            return Err(AppError::internal(format!(
                "a user with id {} exists",
                user.id()
            )));
        }
        if users
            .iter()
            .any(|existing| existing.email() == user.email())
        {
            return Err(UserError::EmailTaken.into());
        }
        users.push(user.clone());
        Ok(())
    }

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError> {
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner);
        Ok(users.iter().find(|user| user.id() == id).cloned())
    }

    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError> {
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner);
        Ok(users.iter().find(|user| user.email() == email).cloned())
    }

    async fn list(&self, page: PageRequest) -> Result<Vec<User>, AppError> {
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner);
        let mut sorted: Vec<&User> = users.iter().collect();
        // Oldest first, as in Postgres: by creation time, then by id.
        sorted.sort_by_key(|user| (user.created_at(), user.id()));
        Ok(sorted
            .into_iter()
            .skip(page.offset() as usize)
            .take(page.limit() as usize)
            .cloned()
            .collect())
    }
}
