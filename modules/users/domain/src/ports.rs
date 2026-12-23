use async_trait::async_trait;
use kernel::{AppError, Change, ChangeFilter, Page, PageRequest};
use uuid::Uuid;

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

/// A deleted user's erasure that has not finished, as [`Erasures`] keeps it
/// (ADR 0094).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Erasure {
    /// The erasure's id, which its first pass carries: a pass of another
    /// erasure of the same user, or of one that has finished, erases
    /// nothing.
    pub id: Uuid,
    /// Whether the erasure's first pass has succeeded.
    pub first_pass_done: bool,
    /// The last pass queued the latest, the only one that erases: none
    /// until the first pass queues one.
    pub latest_pass: Option<Uuid>,
}

/// The erasures of deleted users that have not finished (ADR 0094). While
/// one has not, no account is made under the user's id, since a pass of it
/// erases by that id; and only its passes erase, its first pass and its
/// latest last pass, so that a pass that a later one superseded, or one of
/// an erasure that has finished, run late, changes nothing.
#[async_trait]
pub trait Erasures: Send + Sync {
    /// Notes that an erasure of the user `id` has begun, as `erasure`, a
    /// new id, unless one has begun and not ended, which it leaves as it
    /// is. Returns the id of the erasure that has begun: `erasure`, or that
    /// of the one that had, so that a deletion tried again, or two at once,
    /// share it.
    async fn begin_erasure(&self, id: UserId, erasure: Uuid) -> Result<Uuid, AppError>;

    /// The erasure of the user `id`, if it has begun and not ended.
    async fn erasure(&self, id: UserId) -> Result<Option<Erasure>, AppError>;

    /// Makes `pass` the latest last pass of the erasure `erasure` of the
    /// user `id`, and, if `first_pass_done`, notes that its first pass has
    /// succeeded; a first pass that has succeeded stays so. Returns whether
    /// it did: not once that erasure has ended, or for another, which it
    /// leaves as they are, and it never begins one.
    async fn set_latest_pass(
        &self,
        id: UserId,
        erasure: Uuid,
        pass: Uuid,
        first_pass_done: bool,
    ) -> Result<bool, AppError>;

    /// Ends the erasure of `id` once a last pass has succeeded: `Some(pass)`
    /// if `pass` is its latest last pass and its first pass has succeeded;
    /// `None`, a last pass that an earlier release queued, which names no
    /// pass, if no last pass is its latest. Returns whether it ended.
    async fn end_erasure(&self, id: UserId, pass: Option<Uuid>) -> Result<bool, AppError>;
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
