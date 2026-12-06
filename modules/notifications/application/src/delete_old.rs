use std::sync::Arc;

use chrono::TimeDelta;
use kernel::{AppError, Clock};
use notifications_domain::NotificationRepository;

/// Deletes the notifications that were sent or given up on more than the
/// retention period ago (`MAIL_RETENTION_DAYS`, 30 days by default), with
/// their recipients (ADR 0039). A pending notification is kept, however
/// old: it has yet to be sent.
///
/// Each run deletes at most [`Self::BATCH_SIZE`], so that no statement
/// holds its locks for long; `server` runs it again while a batch is full,
/// and every hour. Only the system runs it, so it takes no actor (ADR
/// 0033). Several instances may run it at once: each deletes other rows.
#[derive(Clone)]
pub struct DeleteOldNotifications {
    notifications: Arc<dyn NotificationRepository>,
    clock: Arc<dyn Clock>,
    retention: TimeDelta,
}

impl DeleteOldNotifications {
    /// The most notifications that a run deletes.
    pub const BATCH_SIZE: u32 = 1000;

    pub fn new(
        notifications: Arc<dyn NotificationRepository>,
        clock: Arc<dyn Clock>,
        retention: TimeDelta,
    ) -> Self {
        Self {
            notifications,
            clock,
            retention,
        }
    }

    /// Returns how many notifications it deleted.
    pub async fn execute(&self) -> Result<u64, AppError> {
        self.notifications
            .delete_settled(self.clock.now() - self.retention, Self::BATCH_SIZE)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{DateTime, TimeDelta, Utc};
    use kernel::{AppError, Clock, FixedClock, SystemClock};
    use notifications_domain::{
        DeliveryError, Email, EmailAddress, Message, Notification, NotificationRepository,
        NotificationStatus, Subject,
    };
    use notifications_infrastructure::InMemoryNotificationRepository;

    use super::DeleteOldNotifications;

    const RETENTION: TimeDelta = TimeDelta::days(30);
    const LEASE: TimeDelta = TimeDelta::minutes(5);

    fn email(to: &str, now: DateTime<Utc>) -> Notification {
        let email = Email::new(
            EmailAddress::parse(to).unwrap(),
            Subject::parse("Confirm your address").unwrap(),
            "Follow the link.",
        );
        Notification::new(Message::Email(email), now)
    }

    /// An outbox with one email sent at `now`, one given up on and one
    /// still waiting, each tried with a lease that ends [`LEASE`] later.
    /// The outbox saves outcomes only before a lease ends by the real
    /// clock, so `now` is the real time.
    async fn outbox(now: DateTime<Utc>) -> InMemoryNotificationRepository {
        let outbox = InMemoryNotificationRepository::default();
        for to in ["sent@example.com", "failed@example.com", "busy@example.com"] {
            outbox.insert(&email(to, now)).await.unwrap();
        }
        let lease = now + LEASE;
        for mut claimed in outbox.claim_due(now, lease, 10).await.unwrap() {
            let Message::Email(email) = claimed.message().clone();
            match email.to().as_str() {
                "sent@example.com" => claimed.record_delivery(now),
                "failed@example.com" => {
                    claimed.record_failure(&DeliveryError::permanent("no such mailbox"), now);
                }
                _ => claimed.record_failure(&DeliveryError::temporary("busy"), now),
            }
            assert!(outbox.update(&claimed, lease, now).await.unwrap());
        }
        outbox
    }

    async fn sweep(
        outbox: &InMemoryNotificationRepository,
        at: DateTime<Utc>,
    ) -> Result<u64, AppError> {
        DeleteOldNotifications::new(
            Arc::new(outbox.clone()),
            Arc::new(FixedClock(at)),
            RETENTION,
        )
        .execute()
        .await
    }

    #[tokio::test]
    async fn sent_and_failed_emails_are_kept_for_the_retention_period() {
        let now = SystemClock.now();
        let outbox = outbox(now).await;

        assert_eq!(sweep(&outbox, now + LEASE + RETENTION).await.unwrap(), 0);
        assert_eq!(outbox.all().len(), 3);

        let later = now + LEASE + RETENTION + TimeDelta::seconds(1);
        assert_eq!(sweep(&outbox, later).await.unwrap(), 2);
        let left = outbox.all();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].status(), NotificationStatus::Pending);
    }

    #[tokio::test]
    async fn a_pending_email_is_kept_however_old() {
        let now = SystemClock.now();
        let outbox = InMemoryNotificationRepository::default();
        outbox.insert(&email("ada@example.com", now)).await.unwrap();

        assert_eq!(
            sweep(&outbox, now + RETENTION * 10).await.unwrap(),
            0,
            "never tried, since no worker ran"
        );
        assert_eq!(outbox.all().len(), 1);
    }

    #[tokio::test]
    async fn deletes_a_batch_at_most() {
        let now = SystemClock.now();
        let outbox = InMemoryNotificationRepository::default();
        let batch = DeleteOldNotifications::BATCH_SIZE;
        for _ in 0..=batch {
            let mut sent = email("ada@example.com", now);
            sent.record_delivery(now);
            outbox.insert(&sent).await.unwrap();
        }
        let later = now + RETENTION + TimeDelta::days(1);

        assert_eq!(sweep(&outbox, later).await.unwrap(), u64::from(batch));
        assert_eq!(sweep(&outbox, later).await.unwrap(), 1);
        assert_eq!(sweep(&outbox, later).await.unwrap(), 0);
    }
}
