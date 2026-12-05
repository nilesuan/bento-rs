//! The identity module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from
//! `identity`. Keep it small and stable: plain data and traits, no domain
//! types. The identity application layer implements it
//! (`ServiceAccountDirectoryService`), and `server` hands the implementation
//! to the modules that need it.
//!
//! These are calls between modules inside one process, so they carry no
//! actor: the calling module has already decided that its caller may do
//! what it is doing.

use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

/// Lets other modules know which service accounts exist.
#[async_trait]
pub trait ServiceAccountDirectory: Send + Sync {
    /// Whether a service account has this id.
    async fn service_account_exists(&self, id: Uuid) -> Result<bool, AppError>;
}
