use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};

use crate::{Email, User, UserId};

/// Where users are kept. Implemented in `users-infrastructure` (Postgres and
/// in-memory); every implementation must behave the same.
#[async_trait]
pub trait UserRepository: Send + Sync {
    /// Stores a new user. Fails with [`UserError::EmailTaken`](crate::UserError::EmailTaken)
    /// if another user has the same email, and with an internal error if a
    /// user has the same id.
    async fn insert(&self, user: &User) -> Result<(), AppError>;

    async fn find_by_id(&self, id: UserId) -> Result<Option<User>, AppError>;

    async fn find_by_email(&self, email: &Email) -> Result<Option<User>, AppError>;

    /// A page of users, newest first: by when they registered, then by id
    /// ([`TimeAndId`](kernel::TimeAndId)).
    async fn list(&self, page: PageRequest) -> Result<Page<User>, AppError>;

    /// Deletes the user, and saves `change`, the record of the action that
    /// deleted them, in the same transaction (ADR 0049). Returns whether
    /// there was one: deleting a user who is gone already changes nothing,
    /// and saves no record.
    async fn delete(&self, id: UserId, change: &Change) -> Result<bool, AppError>;
}

/// The records of the users that were deleted (ADR 0049). Read only:
/// nothing changes or deletes a record.
#[async_trait]
pub trait ChangeLog: Send + Sync {
    /// The changes that `filter` lists, the newest first, a page at a time.
    /// May lag a moment behind the writes.
    async fn list(
        &self,
        filter: &ChangeFilter,
        page: PageRequest,
    ) -> Result<Page<Change>, AppError>;
}

/// Ends the sessions of a user whom the users module deletes.
///
/// Users states what it needs in its own terms; it does not depend on the
/// module that signs users in. In the server, the identity module answers,
/// through a bridge (`server/src/bridges/users.rs`).
#[async_trait]
pub trait UserSessions: Send + Sync {
    /// Ends every session of the user: each access token they hold is
    /// refused from now on, until it would have expired. Fails when they
    /// cannot be ended. Ending them again does no harm.
    async fn end_all(&self, id: UserId) -> Result<(), AppError>;
}
