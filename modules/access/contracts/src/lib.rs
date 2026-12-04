//! The access module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from `access`.
//! The access application layer implements it (`PermissionDirectoryService`)
//! and `server` hands the implementation to the modules that need it: the
//! identity module puts a user's grants in their access token.

use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

/// Answers what a user may do.
#[async_trait]
pub trait PermissionDirectory: Send + Sync {
    /// The grants of every role the user holds: permission names or
    /// wildcards (`orders.*`, `*`), sorted, without duplicates.
    async fn permissions_of(&self, user_id: Uuid) -> Result<Vec<String>, AppError>;
}
