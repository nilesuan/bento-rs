//! The identity module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from
//! `identity`. Keep it small and stable: plain data and traits, no domain
//! types. The identity application layer implements it
//! (`ServiceAccountDirectoryService`, `TokenRevocationService`), and
//! `framework` hands the implementation to the modules that need it.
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

/// Lets other modules stop a user's access tokens: the users module, as it
/// deletes one.
#[async_trait]
pub trait TokenRevocation: Send + Sync {
    /// Refuses every access token that this server signed for the user,
    /// whenever it was issued, on every instance that shares the list of
    /// revoked tokens, until even one that a refresh under way may still
    /// issue has expired. Revoking again writes the entry again. Fails when
    /// the list cannot answer. An identity provider's tokens are the
    /// provider's: this does not stop them.
    async fn revoke_user(&self, id: Uuid) -> Result<(), AppError>;
}
