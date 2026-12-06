//! The port through which every module erases a deleted user's data.
//!
//! When an admin deletes a user, the users module deletes the account and
//! queues a job, and the job asks every module that holds data about users
//! to erase theirs, through [`UserEraser`]: at once, and again once nothing
//! that began while the account existed can still be writing. A module
//! implements it in its application layer and lists it as
//! `<Module>UseCases::user_eraser()`; `server` collects them, in order, and
//! gives them to the users module (ADR 0042). No module learns of another.

use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::AppError;

/// A user whose data is being erased, as their account named them before
/// it was deleted. Deletion can fail, and a valid provider token can recreate
/// the account. Find the data using this value alone, whether or not an
/// account currently exists.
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
    /// Until when what a module keeps under the address alone, naming no
    /// account, counts as theirs: on the job's first pass, a moment before
    /// their account was deleted; on its last, when nothing that began
    /// while the account existed can still be writing. Someone may sign up
    /// with the address in the meantime, so a module that finds data by
    /// the address alone erases only what it got until then. An id is
    /// never given to another person: behind an identity provider, only
    /// the same identity gets the same id back.
    pub until: DateTime<Utc>,
}

impl fmt::Debug for ErasedUser {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErasedUser")
            .field("id", &self.id)
            .field("email", &"<redacted>")
            .field("until", &self.until)
            .finish()
    }
}

/// Held by a writer until its account-dependent write finishes.
pub type UserPermit = Box<dyn Send>;

#[async_trait]
pub trait ActiveUsers: Send + Sync {
    /// Keep a live account from being deleted until the permit drops.
    async fn admit(&self, id: Uuid) -> Result<Option<UserPermit>, AppError>;
}

/// Erases what one module holds about a user who was deleted: their rows,
/// their place in other rows, and what can still act for them, such as
/// sessions. A module that holds data about users implements it in its
/// application layer; `server` gives every implementation to the users
/// module, which runs them from a background job, as the system.
///
/// An eraser must be idempotent: the job runs every eraser at least twice,
/// first at once and last once requests and jobs that were running have
/// ended, again whenever any eraser fails, and can run twice anyway, so
/// erasing what is gone already is no error. It must not need data that
/// another module holds about the user, which may be erased already: it
/// gets the id, the address and `until`, and nothing else. Return
/// `Internal` for what may pass, such as a store that does not answer: the
/// job is tried again later.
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
            until: DateTime::UNIX_EPOCH,
        };

        let debug = format!("{user:?}");

        assert!(!debug.contains("ada@example.com"), "{debug}");
        assert!(debug.contains(&Uuid::nil().to_string()), "{debug}");
    }
}
