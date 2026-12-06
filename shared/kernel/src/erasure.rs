//! The port through which every module erases a deleted user's data.
//!
//! When an admin deletes a user, the users module deletes the account and
//! queues a job, and the job asks every module that holds data about users
//! to erase theirs, through [`UserEraser`]. A module implements it in its
//! application layer and lists it as `<Module>UseCases::user_eraser()`;
//! `server` collects them, in order, and gives them to the users module
//! (ADR 0042). No module learns of another.

use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::AppError;

/// A user whose data is being erased, as their account named them before
/// it was deleted. The account is gone by the time an eraser runs, so this
/// is all that is left to find their data by.
///
/// Its `Debug` output leaves out the address: personal data never reaches
/// the logs.
#[derive(Clone, PartialEq, Eq)]
pub struct ErasedUser {
    /// The user's id: what most modules keep about them.
    pub id: Uuid,
    /// Their email address, lower-cased, as the users module kept it: what
    /// a module that keeps addresses, such as an email outbox, finds their
    /// data by.
    pub email: String,
    /// When their account was deleted. Someone may sign up with the same
    /// address afterwards, while the erasure is still being tried, so a
    /// module that finds data by address erases only what it held from
    /// then or before. An id is never given to another person: behind an
    /// identity provider, only the same identity gets the same id back.
    pub deleted_at: DateTime<Utc>,
}

impl fmt::Debug for ErasedUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErasedUser")
            .field("id", &self.id)
            .field("email", &"<redacted>")
            .field("deleted_at", &self.deleted_at)
            .finish()
    }
}

/// Held until an admitted write completes. Dropping it releases the account row.
pub type UserPermit = Box<dyn Send>;

/// Admits writes only while the account exists. Its deletion waits for all
/// outstanding permits before any module starts erasing dependent records.
#[async_trait]
pub trait ActiveUsers: Send + Sync {
    async fn admit(&self, id: Uuid) -> Result<Option<UserPermit>, AppError>;
}

/// Erases what one module holds about a user who was deleted: their rows,
/// their place in other rows, and what can still act for them, such as
/// sessions. A module that holds data about users implements it in its
/// application layer; `server` gives every implementation to the users
/// module, which runs them from a background job, as the system.
///
/// An eraser must be idempotent: the job runs again when any eraser fails,
/// and can run twice anyway, so erasing what is gone already is no error.
/// It must not need data that another module holds about the user, which
/// may be erased already: it gets the id and the address, and nothing
/// else. Return `Internal` for what may pass, such as a store that does
/// not answer: the job is tried again later.
#[async_trait]
pub trait UserEraser: Send + Sync {
    /// Erases everything the module holds about `user`.
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_leaves_out_the_address() {
        let user = ErasedUser {
            id: Uuid::nil(),
            email: "ada@example.com".to_owned(),
            deleted_at: DateTime::UNIX_EPOCH,
        };

        let debug = format!("{user:?}");

        assert!(!debug.contains("ada@example.com"), "{debug}");
        assert!(debug.contains(&Uuid::nil().to_string()), "{debug}");
    }
}
