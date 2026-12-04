use std::sync::Arc;

use kernel::{AppError, Clock};
use notifications_domain::{
    Email, EmailAddress, Message, Notification, NotificationRepository, Subject,
};
use uuid::Uuid;

/// Input of [`QueueEmail`]. Raw strings: validating them is the domain's job.
#[derive(Debug, Clone)]
pub struct QueueEmailInput {
    pub to: String,
    pub subject: String,
    pub body: String,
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
        let notification = Notification::new(Message::Email(email), self.clock.now());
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
            to: to.to_owned(),
            subject: "Hello".to_owned(),
            body: "Hi".to_owned(),
        };

        queue.execute(input("ada@example.com")).await.unwrap();
        let err = queue.execute(input("nobody")).await.unwrap_err();

        assert_eq!(outbox.all().len(), 1);
        assert_eq!(err.code(), "notifications.invalid_recipient");
    }
}
