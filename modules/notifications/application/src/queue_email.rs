use std::{fmt, sync::Arc};

use kernel::{AppError, Clock};
use notifications_domain::{
    Email, EmailAddress, Message, Notification, NotificationRepository, Subject,
};
use uuid::Uuid;

/// Input of [`QueueEmail`]. Raw strings: validating them is the domain's job.
#[derive(Clone)]
pub struct QueueEmailInput {
    /// The account the email is about, if any: see
    /// `notifications_contracts::EmailMessage`.
    pub account_id: Option<uuid::Uuid>,
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Written by hand so that the body never reaches the logs: it may hold a
/// link that verifies an address or resets a password.
impl fmt::Debug for QueueEmailInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueEmailInput")
            .field("to", &self.to)
            .field("subject", &self.subject)
            .field("body", &"<redacted>")
            .finish()
    }
}

/// Puts an email in the outbox; [`DeliverDueNotifications`](crate::DeliverDueNotifications)
/// sends it. Returns the notification's id.
///
/// Only other modules call it, through the public contract, so it takes no
/// actor.
#[derive(Clone)]
pub struct QueueEmail {
    notifications: Arc<dyn NotificationRepository>,
    clock: Arc<dyn Clock>,
}

impl QueueEmail {
    pub fn new(notifications: Arc<dyn NotificationRepository>, clock: Arc<dyn Clock>) -> Self {
        Self {
            notifications,
            clock,
        }
    }

    pub async fn execute(&self, input: QueueEmailInput) -> Result<Uuid, AppError> {
        let email = Email::new(
            EmailAddress::parse(&input.to)?,
            Subject::parse(&input.subject)?,
            input.body,
        );
        let notification = Notification::new(Message::Email(email), self.clock.now())
            .for_account(input.account_id);
        self.notifications.insert(&notification).await?;
        Ok(notification.id().as_uuid())
    }
}

#[cfg(test)]
mod tests {
    use kernel::SystemClock;
    use notifications_infrastructure::InMemoryNotificationRepository;

    use super::*;

    #[tokio::test]
    async fn queues_a_valid_email_and_rejects_a_bad_recipient() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let queue = QueueEmail::new(outbox.clone(), Arc::new(SystemClock));
        let input = |to: &str| QueueEmailInput {
            account_id: None,
            to: to.to_owned(),
            subject: "Hello".to_owned(),
            body: "Hi".to_owned(),
        };

        queue.execute(input("ada@example.com")).await.unwrap();
        let err = queue.execute(input("nobody")).await.unwrap_err();

        assert_eq!(outbox.all().len(), 1);
        assert_eq!(err.code(), "notifications.invalid_recipient");
    }

    #[test]
    fn debug_output_leaves_out_the_body() {
        let input = QueueEmailInput {
            account_id: None,
            to: "ada@example.com".to_owned(),
            subject: "Reset your password".to_owned(),
            body: "https://app.example/reset-password?token=s3cr3t".to_owned(),
        };

        let debug = format!("{input:?}");

        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(debug.contains("ada@example.com"), "{debug}");
    }
}
