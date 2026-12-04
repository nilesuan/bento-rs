//! The notifications module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from
//! `notifications`. The notifications application layer implements it
//! (`NotifierService`) and `server` hands the implementation to the modules
//! that need it.

use async_trait::async_trait;
use kernel::AppError;

/// A plain-text email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailMessage {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Sends notifications on other modules' behalf.
///
/// Messages are queued and delivered in the background, with retries, so a
/// slow or failing mail server never fails the caller. Delivery is at least
/// once. Email is the only channel so far; SMS and push would be new methods.
#[async_trait]
pub trait Notifier: Send + Sync {
    /// Queues an email. Fails with `notifications.invalid_recipient` or
    /// `notifications.invalid_subject` if it could never be delivered.
    async fn send_email(&self, message: EmailMessage) -> Result<(), AppError>;
}
