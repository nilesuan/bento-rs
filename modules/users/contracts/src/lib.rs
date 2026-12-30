//! The users module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from `users`.
//! Keep it small and stable: plain data and traits, no domain types. The
//! users application layer implements it (`UserDirectoryService`,
//! `UserRegistryService`) and `framework` hands the implementations to the
//! modules that need them.
//!
//! These are calls between modules inside one process, so they carry no
//! actor: the calling module has already decided that its caller may do
//! what it is doing.

use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

/// What other modules may know about a user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSummary {
    pub id: Uuid,
    /// Their address exactly, to send to. One that an earlier release
    /// stored may hold a character that does not show (ADR 0127), and any
    /// may look like another's: where people read it, show the id too.
    pub email: String,
    pub name: String,
}

/// Lets other modules look users up.
#[async_trait]
pub trait UserDirectory: Send + Sync {
    /// The user with this id, or `None` if there is none.
    async fn find_user(&self, id: Uuid) -> Result<Option<UserSummary>, AppError>;

    /// Those of `ids` that users have, in any order: one call for many.
    async fn users_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError>;

    /// The user with this email, in any letter case, or `None` if there is
    /// none or the address is not valid.
    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserSummary>, AppError>;
}

/// Lets other modules create users. The identity module signs people up
/// through it, and creates the users that an identity provider signs in.
#[async_trait]
pub trait UserRegistry: Send + Sync {
    /// Registers a user. Fails with `users.invalid_email`,
    /// `users.invalid_name` or `users.email_taken`.
    async fn register_user(&self, email: &str, name: &str) -> Result<UserSummary, AppError>;

    /// Registers a user under an id the caller chose, such as one derived
    /// from an identity provider's user. If a user has the id already, it
    /// returns that user, unchanged: the call can be repeated, and two calls
    /// racing under one id get the same user. Otherwise it fails like
    /// [`register_user`](Self::register_user), or with 409
    /// `users.erasure_pending` while the erasure of a deleted user who had
    /// the id goes on, and for the longest a request or a try of a job may
    /// run, and a minute, after it has ended: a pass of it may still erase
    /// by the id until then (ADR 0094). The same call succeeds once that has
    /// passed.
    async fn register_user_with_id(
        &self,
        id: Uuid,
        email: &str,
        name: &str,
    ) -> Result<UserSummary, AppError>;
}
