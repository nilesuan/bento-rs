use async_trait::async_trait;
use kernel::{AppError, Page, PageRequest};

use crate::{Email, User, UserId};

/// Where users are kept. Implemented in `users-infrastructure` (Postgres and
/// in-memory); every implementation must behave the same.
#[async_trait]
pub trait UserRepository: Send + Sync {
    /// Hold the live account against deletion until the permit drops.
    async fn admit(&self, id: UserId) -> Result<Option<kernel::UserPermit>, AppError>;

    /// Stores a new user. Fails with [`UserError::EmailTaken`](crate::UserError::EmailTaken)
    /// if another user has the same email, and with an internal error if a
    /// user has the same id.
    async fn insert(&self, user: &User) -> Result<(), AppError>;

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError>;

    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError>;

    /// A page of users, newest first: by when they registered, then by id
    /// ([`TimeAndId`](kernel::TimeAndId)).
    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError>;

    /// Deletes the user. Returns whether there was one: deleting a user who
    /// is gone already changes nothing.
    async fn delete(&self, id: UserId) -> Result<bool, AppError>;
}
