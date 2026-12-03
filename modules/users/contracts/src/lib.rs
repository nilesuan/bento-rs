//! The users module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from `users`.
//! Keep it small and stable: plain data and traits, no domain types. The
//! users application layer implements it (`UserDirectoryService`) and
//! `server` hands the implementation to whoever needs it.

use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

/// What other modules may know about a user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSummary {
    pub id: Uuid,
    pub email: String,
    pub name: String,
}

/// Lets other modules look users up.
#[async_trait]
pub trait UserDirectory: Send + Sync {
    /// The user with this id, or `None` if there is none.
    async fn find_user(&self, id: Uuid) -> Result<Option<UserSummary>, AppError>;
}
