//! The notifications module's public interface.
//!
//! Other modules may depend on this crate and on nothing else from
//! `notifications`. The notifications application layer implements it
//! (`NotifierService`) and `framework` hands the implementation to the modules
//! that need it.

use std::fmt;

use async_trait::async_trait;
use kernel::AppError;

/// A plain-text email.
#[derive(Clone, PartialEq, Eq)]
pub struct EmailMessage {
    /// The account the email is about, if any. Deleting that user deletes
    /// it, whatever its address and whenever it was queued, and deleting
    /// another user with the same address does not (ADR 0042). With `None`,
    /// it goes with whoever has its address when they are deleted.
    pub account_id: Option<uuid::Uuid>,
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Written by hand so that the body never reaches the logs: it may hold a
/// link that verifies an address or resets a password.
impl fmt::Debug for EmailMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailMessage")
            .field("to", &self.to)
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .finish()
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_output_leaves_out_the_body() {
        let message = EmailMessage {
            account_id: None,
            to: "ada@example.com".to_owned(),
            subject: "Reset your password".to_owned(),
            body: "https://app.example/reset-password?token=s3cr3t".to_owned(),
        };

        let debug = format!("{message:?}");

        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(debug.contains("ada@example.com"), "{debug}");
        assert!(debug.contains("Reset your password"), "{debug}");
    }
}
