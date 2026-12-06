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
/// instances can run this side by side. Each is held through its send
/// ([`NotificationRepository::hold_claimed`]): one deleted since the claim,
/// when its recipient was erased, is not sent, and an erasure that comes
/// during the send waits until it has ended.
#[derive(Clone)]
pub struct DeliverDueNotifications {
    notifications: Arc<dyn NotificationRepository>,
    email: Arc<dyn EmailSender>,
    clock: Arc<dyn Clock>,
}

impl DeliverDueNotifications {
    pub const BATCH_SIZE: u32 = 20;

    /// The deadline for the whole batch. A notification claimed by a worker
    /// that then died is retried after this.
    const LEASE: TimeDelta = TimeDelta::minutes(5);

    // Leave time for the outbox write after the send finishes or times out.
    const UPDATE_RESERVE: TimeDelta = TimeDelta::seconds(5);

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
        let send_budget = (Self::LEASE - Self::UPDATE_RESERVE)
            .to_std()
            .expect("positive send budget");
        let batch_send_deadline = std::time::Instant::now() + send_budget;
        let now = self.clock.now();
        let due = self
            .notifications
            .claim_due(now, now + Self::LEASE, Self::BATCH_SIZE)
            .await?;

        let mut report = DeliveryReport::default();
        for mut notification in due {
            let lease = notification.next_attempt_at();
            let started = std::time::Instant::now();
            let Ok(remaining_budget) = (lease - self.clock.now() - Self::UPDATE_RESERVE).to_std()
            else {
                break;
            };
            let deadline = batch_send_deadline.min(started + remaining_budget);
            if std::time::Instant::now() >= deadline {
                break;
            }
            // Erasing its recipient may have deleted it since the claim
            // (ADR 0042): send it only if it is still there, and still ours,
            // and hold it until the send has ended, so that an erasure that
            // comes meanwhile waits for the send.
            let Some(held) = self
                .notifications
                .hold_claimed(notification.id(), lease, self.clock.now())
                .await?
            else {
                continue;
            };
            let outcome = match notification.message() {
                Message::Email(email) => self.email.send(email, deadline).await,
            };
            // Before the outcome is saved, which takes the same lock.
            drop(held);
            match outcome {
                Ok(()) => notification.record_delivery(self.clock.now()),
                Err(err) => notification.record_failure(&err, self.clock.now()),
            }
            if !self
                .notifications
                .update(&notification, lease, self.clock.now())
                .await?
            {
                continue;
            }
            // The reason stays in `last_error`, out of the log: a mail
            // server's reply often repeats the recipient's address.
            let id = notification.id();
            let attempts = notification.attempts();
            match notification.status() {
                NotificationStatus::Sent => report.sent += 1,
                NotificationStatus::Pending => {
                    report.retrying += 1;
                    tracing::warn!(
                        notification = %id,
                        attempts,
                        next_attempt_at = %notification.next_attempt_at(),
                        "a delivery failed and will be tried again; its reason is in last_error"
                    );
                }
                NotificationStatus::Failed => {
                    report.failed += 1;
                    tracing::error!(
                        notification = %id,
                        attempts,
                        "a notification was given up on; its reason is in last_error"
                    );
                }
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
        queue_at(outbox, to, SystemClock.now()).await;
    }

    async fn queue_at(
        outbox: &Arc<InMemoryNotificationRepository>,
        to: &str,
        at: chrono::DateTime<chrono::Utc>,
    ) {
        QueueEmail::new(outbox.clone(), Arc::new(kernel::FixedClock(at)))
            .execute(QueueEmailInput {
                account_id: None,
                to: to.to_owned(),
                subject: "Hello".to_owned(),
                body: "Hi".to_owned(),
            })
            .await
            .unwrap();
    }

    /// Sends as the mailbox does, and meanwhile erases `erased`, as a
    /// deleted user's erasure would while a batch is being delivered.
    struct ErasingWhileSending {
        mailbox: InMemoryMailbox,
        outbox: Arc<InMemoryNotificationRepository>,
        erased: &'static str,
    }

    #[async_trait]
    impl EmailSender for ErasingWhileSending {
        async fn send(
            &self,
            email: &Email,
            deadline: std::time::Instant,
        ) -> Result<(), DeliveryError> {
            self.outbox
                .delete_addressed_to(uuid::Uuid::now_v7(), self.erased, SystemClock.now())
                .await
                .unwrap();
            self.mailbox.send(email, deadline).await
        }
    }

    #[tokio::test]
    async fn an_email_erased_after_its_batch_was_claimed_is_not_sent() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let now = SystemClock.now();
        queue_at(&outbox, "bob@example.com", now - TimeDelta::seconds(1)).await;
        queue_at(&outbox, "ada@example.com", now).await;
        let mailbox = InMemoryMailbox::default();
        let deliver = DeliverDueNotifications::new(
            outbox.clone(),
            Arc::new(ErasingWhileSending {
                mailbox: mailbox.clone(),
                outbox: outbox.clone(),
                erased: "ada@example.com",
            }),
            Arc::new(SystemClock),
        );

        let report = deliver.execute().await.unwrap();

        let sent: Vec<String> = mailbox
            .take()
            .iter()
            .map(|email| email.to().as_str().to_owned())
            .collect();
        assert_eq!(
            sent,
            ["bob@example.com"],
            "both were claimed, and hers was erased while his was sent"
        );
        assert_eq!(report.attempted(), 1);
        assert_eq!(outbox.all().len(), 1, "only his is left");
    }

    /// Sends as the mailbox does, and meanwhile tries, for a moment, to
    /// erase the recipient of the email it is sending, as a deleted user's
    /// erasure that came during the send would: records whether it could.
    struct ErasingWhatItSends {
        mailbox: InMemoryMailbox,
        outbox: Arc<InMemoryNotificationRepository>,
        erased_during_the_send: std::sync::Mutex<Vec<bool>>,
    }

    #[async_trait]
    impl EmailSender for ErasingWhatItSends {
        async fn send(
            &self,
            email: &Email,
            deadline: std::time::Instant,
        ) -> Result<(), DeliveryError> {
            let erasing = self.outbox.delete_addressed_to(
                uuid::Uuid::now_v7(),
                email.to().as_str(),
                SystemClock.now(),
            );
            let erased = tokio::time::timeout(std::time::Duration::from_millis(100), erasing)
                .await
                .is_ok();
            self.erased_during_the_send.lock().unwrap().push(erased);
            self.mailbox.send(email, deadline).await
        }
    }

    #[tokio::test]
    async fn an_erasure_that_comes_during_a_send_waits_until_it_has_ended() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        queue(&outbox, "ada@example.com").await;
        let mailbox = InMemoryMailbox::default();
        let sender = Arc::new(ErasingWhatItSends {
            mailbox: mailbox.clone(),
            outbox: outbox.clone(),
            erased_during_the_send: std::sync::Mutex::default(),
        });
        let deliver =
            DeliverDueNotifications::new(outbox.clone(), sender.clone(), Arc::new(SystemClock));

        let report = deliver.execute().await.unwrap();

        assert_eq!(
            *sender.erased_during_the_send.lock().unwrap(),
            [false],
            "the erasure waited while the email was being sent"
        );
        assert_eq!((report.sent, mailbox.take().len()), (1, 1));
        assert_eq!(
            outbox.all()[0].status(),
            NotificationStatus::Sent,
            "the outcome is saved once the send has ended"
        );
        assert_eq!(
            outbox
                .delete_addressed_to(uuid::Uuid::now_v7(), "ada@example.com", SystemClock.now())
                .await
                .unwrap(),
            1,
            "and then the erasure deletes it"
        );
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

    #[tokio::test]
    async fn skips_sending_when_the_update_reserve_is_reached() {
        assert_batch_does_not_send(TimeDelta::minutes(5) - TimeDelta::seconds(1)).await;
    }

    #[tokio::test]
    async fn skips_a_batch_that_expired_during_claim() {
        assert_batch_does_not_send(TimeDelta::minutes(6)).await;
    }

    async fn assert_batch_does_not_send(elapsed: TimeDelta) {
        struct DelayedClaimClock(std::sync::atomic::AtomicBool, TimeDelta);
        impl Clock for DelayedClaimClock {
            fn now(&self) -> chrono::DateTime<chrono::Utc> {
                let after_claim = self.0.swap(true, std::sync::atomic::Ordering::SeqCst);
                SystemClock.now()
                    + if after_claim {
                        self.1
                    } else {
                        TimeDelta::zero()
                    }
            }
        }
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        queue(&outbox, "ada@example.com").await;
        let mailbox = Arc::new(InMemoryMailbox::default());
        let worker = DeliverDueNotifications::new(
            outbox,
            mailbox.clone(),
            Arc::new(DelayedClaimClock(false.into(), elapsed)),
        );
        assert_eq!(worker.execute().await.unwrap().attempted(), 0);
        assert!(mailbox.take().is_empty());
    }

    struct Unreachable;

    #[async_trait]
    impl EmailSender for Unreachable {
        async fn send(
            &self,
            _email: &Email,
            _deadline: std::time::Instant,
        ) -> Result<(), DeliveryError> {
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
