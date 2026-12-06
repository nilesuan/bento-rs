use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use kernel::{AppError, Page, PageRequest};
use users_domain::{Email, User, UserError, UserId, UserRepository};

/// [`UserRepository`] kept in memory, for tests and for running the server
/// without a database. Behaves like [`PgUserRepository`](crate::PgUserRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryUserRepository {
    admissions: Arc<tokio::sync::RwLock<()>>,
    users: Arc<RwLock<Vec<User>>>,
}

#[async_trait]
impl UserRepository for InMemoryUserRepository {
    async fn admit(&self, id: UserId) -> Result<Option<kernel::UserPermit>, AppError> {
        let permit = self.admissions.clone().read_owned().await;
        Ok(self
            .find_by_id(id)
            .await?
            .map(|_| Box::new(permit) as kernel::UserPermit))
    }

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

    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError> {
        let users = self.users.read().unwrap_or_else(PoisonError::into_inner);
        // Newest first, in Postgres's order. Only the page's users are
        // copied.
        Ok(page
            .read(users.iter(), |user| crate::postgres::sort_key(user))?
            .map(User::clone))
    }

    async fn delete(&self, id: UserId) -> Result<bool, AppError> {
        let _exclusive = self.admissions.write().await;
        let mut users = self.users.write().unwrap_or_else(PoisonError::into_inner);
        let before = users.len();
        users.retain(|user| user.id() != id);
        Ok(users.len() < before)
    }
}
