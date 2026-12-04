use std::sync::Arc;

use chrono::TimeDelta;
use kernel::{AppError, Clock};
use notifications_domain::{EmailSender, Message, NotificationRepository, NotificationStatus};

/// What one run of [`DeliverDueNotifications`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeliveryReport {
    pub sent: usize,
    /// Failed this time; tried again later.
    pub retrying: usize,
    /// Failed for good.
    pub failed: usize,
}

impl DeliveryReport {
    pub fn attempted(&self) -> usize {
        self.sent + self.retrying + self.failed
    }
}

/// Delivers the notifications that are due, up to [`Self::BATCH_SIZE`] per
/// run, and records each outcome. `server` runs it every few seconds.
///
/// A notification is leased while it is being delivered, so several server
/// instances can run this side by side.
#[derive(Clone)]
pub struct DeliverDueNotifications {
    notifications: Arc<dyn NotificationRepository>,
    email: Arc<dyn EmailSender>,
    clock: Arc<dyn Clock>,
}

impl DeliverDueNotifications {
    pub const BATCH_SIZE: u32 = 20;

    /// Longer than a batch can take. A notification claimed by a worker
    /// that then died is retried after this.
    const LEASE: TimeDelta = TimeDelta::minutes(5);

    pub fn new(
        notifications: Arc<dyn NotificationRepository>,
        email: Arc<dyn EmailSender>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            notifications,
            email,
            clock,
        }
    }

    pub async fn execute(&self) -> Result<DeliveryReport, AppError> {
        let now = self.clock.now();
        let due = self
            .notifications
            .claim_due(now, now + Self::LEASE, Self::BATCH_SIZE)
            .await?;

        let mut report = DeliveryReport::default();
        for mut notification in due {
            let outcome = match notification.message() {
                Message::Email(email) => self.email.send(email).await,
            };
            match outcome {
                Ok(()) => notification.record_delivery(self.clock.now()),
                Err(err) => notification.record_failure(&err, self.clock.now()),
            }
            self.notifications.update(&notification).await?;
            match notification.status() {
                NotificationStatus::Sent => report.sent += 1,
                NotificationStatus::Pending => report.retrying += 1,
                NotificationStatus::Failed => report.failed += 1,
            }
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use kernel::SystemClock;
    use notifications_domain::{DeliveryError, Email};
    use notifications_infrastructure::{InMemoryMailbox, InMemoryNotificationRepository};

    use super::*;
    use crate::{QueueEmail, QueueEmailInput};

    async fn queue(outbox: &Arc<InMemoryNotificationRepository>, to: &str) {
        QueueEmail::new(outbox.clone(), Arc::new(SystemClock))
            .execute(QueueEmailInput {
                to: to.to_owned(),
                subject: "Hello".to_owned(),
                body: "Hi".to_owned(),
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn delivers_due_emails_once() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let mailbox = InMemoryMailbox::default();
        queue(&outbox, "ada@example.com").await;
        let deliver =
            DeliverDueNotifications::new(outbox, Arc::new(mailbox.clone()), Arc::new(SystemClock));

        let first = deliver.execute().await.unwrap();
        let second = deliver.execute().await.unwrap();

        assert_eq!(first.sent, 1);
        assert_eq!(second.attempted(), 0);
        let sent = mailbox.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to().as_str(), "ada@example.com");
    }

    struct Unreachable;

    #[async_trait]
    impl EmailSender for Unreachable {
        async fn send(&self, _email: &Email) -> Result<(), DeliveryError> {
            Err(DeliveryError::temporary("connection refused"))
        }
    }

    #[tokio::test]
    async fn failed_deliveries_are_retried_later() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        queue(&outbox, "ada@example.com").await;
        let deliver = DeliverDueNotifications::new(
            outbox.clone(),
            Arc::new(Unreachable),
            Arc::new(SystemClock),
        );

        let report = deliver.execute().await.unwrap();

        assert_eq!(report.retrying, 1);
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Pending);
        assert_eq!(stored.last_error(), Some("connection refused"));
        // Not due again until the back-off has passed.
        assert_eq!(deliver.execute().await.unwrap().attempted(), 0);
    }
}
