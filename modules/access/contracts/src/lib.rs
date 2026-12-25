//! The access module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from `access`.
//! Keep it small and stable: plain data and traits, no domain types. The
//! access application layer implements it (`AccessGrantsService`), and
//! `framework` hands the implementation to the modules that need it.
//!
//! These are calls between modules inside one process, so they carry no
//! actor to authorize: the calling module has already decided that its
//! caller may do what it is doing. A call that changes who may do what
//! carries the `kernel::Change` that records it instead, which the calling
//! module makes, since only it knows who acted and why (ADR 0041).

use async_trait::async_trait;
use kernel::{AppError, Change};
use uuid::Uuid;

/// Lets the modules that keep principals, such as users and service
/// accounts, tell the access module about them.
#[async_trait]
pub trait AccessGrants: Send + Sync {
    /// Takes away every role, group membership and policy given to the
    /// principal `id`, which its module deleted, and records `change` with
    /// the access module's changes, in the same transaction, if it took
    /// anything away. `change` names who deleted the principal and with
    /// what action, such as `identity:DeleteServiceAccount`, or the system
    /// for a background job; the principal's URN as its resource; and `id`
    /// as its principal. Doing it twice changes nothing and records nothing.
    async fn forget_principal(&self, id: Uuid, change: &Change) -> Result<(), AppError>;
}
