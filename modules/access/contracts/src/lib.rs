//! The access module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from `access`.
//! Keep it small and stable: plain data and traits, no domain types. The
//! access application layer implements it (`AccessGrantsService`), and
//! `server` hands the implementation to the modules that need it.
//!
//! These are calls between modules inside one process, so they carry no
//! actor: the calling module has already decided that its caller may do
//! what it is doing.

use async_trait::async_trait;
use kernel::AppError;
use uuid::Uuid;

/// Lets the modules that keep principals, such as users and service
/// accounts, tell the access module about them.
#[async_trait]
pub trait AccessGrants: Send + Sync {
    /// Takes away every role, group membership and policy given to the
    /// principal `id`, which its module deleted. Doing it twice changes
    /// nothing.
    async fn forget_principal(&self, id: Uuid) -> Result<(), AppError>;
}
