use std::sync::Arc;

use chrono::TimeDelta;
use kernel::{AppError, Clock};
use notifications_domain::{
    EmailSender, Message, Notification, NotificationRepository, NotificationStatus,
};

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

    /// The deadline for the whole batch. A notification claimed by a worker
    /// that then died is retried after this. `server` reads it to know how
    /// long a batch may keep the worker.
    pub const LEASE: TimeDelta = TimeDelta::minutes(5);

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
        self.execute_until(|| false).await
    }

    /// As [`execute`](Self::execute), but stops between two emails once
    /// `stop` says so: the email in hand is sent and its outcome saved, and
    /// the rest of the batch is given back to the outbox, due at once, with
    /// no try counted. A worker told to stop thus waits for one send at
    /// most, not for a batch, which may take up to its lease.
    pub async fn execute_until(&self, stop: impl Fn() -> bool) -> Result<DeliveryReport, AppError> {
        if stop() {
            return Ok(DeliveryReport::default());
        }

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
        let mut due = due.into_iter();
        while let Some(mut notification) = due.next() {
            if stop() {
                let given_back = self
                    .give_back(std::iter::once(notification).chain(due))
                    .await?;
                tracing::info!(
                    given_back,
                    "told to stop: the rest of the batch is given back, due at once"
                );
                break;
            }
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
            let outcome = match notification.message() {
                Message::Email(email) => self.email.send(email, deadline).await,
            };
            match outcome {
                Ok(()) => notification.record_delivery(self.clock.now()),
                Err(err) => notification.record_failure(&err, self.clock.now()),
            }
            match self
                .notifications
                .update(&notification, lease, self.clock.now())
                .await
            {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    // This send was already attempted. Keep its lease so a
                    // failed save does not make it immediately deliverable.
                    if let Err(release_error) = self.give_back(due).await {
                        tracing::warn!(
                            ?release_error,
                            "could not release all untouched notifications"
                        );
                    }
                    return Err(error);
                }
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

    /// Gives `notifications`, claimed and not tried, back to the outbox:
    /// each one's lease ends now, so it is due at once, and no try is
    /// counted. Returns how many went back. One whose lease has run out
    /// meanwhile is due already, and is left as it is.
    async fn give_back(
        &self,
        notifications: impl Iterator<Item = Notification>,
    ) -> Result<usize, AppError> {
        let mut given_back = 0;
        let mut errors = Vec::new();
        for mut notification in notifications {
            let lease = notification.next_attempt_at();
            let now = self.clock.now();
            // A lease that ends now: due again at once.
            notification.lease(now);
            match self.notifications.update(&notification, lease, now).await {
                Ok(true) => given_back += 1,
                Ok(false) => {}
                Err(error) => errors.push(error),
            }
        }
        if errors.is_empty() {
            Ok(given_back)
        } else {
            Err(AppError::internal(format!(
                "released {given_back} untouched notifications; release errors: {errors:?}"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use chrono::{DateTime, Utc};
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

    #[derive(Default)]
    struct FailingOutbox(InMemoryNotificationRepository);

    #[async_trait]
    impl NotificationRepository for FailingOutbox {
        async fn insert(&self, notification: &Notification) -> Result<(), AppError> {
            self.0.insert(notification).await
        }

        async fn claim_due(
            &self,
            now: DateTime<Utc>,
            lease_until: DateTime<Utc>,
            limit: u32,
        ) -> Result<Vec<Notification>, AppError> {
            self.0.claim_due(now, lease_until, limit).await
        }

        async fn update(
            &self,
            notification: &Notification,
            lease: DateTime<Utc>,
            now: DateTime<Utc>,
        ) -> Result<bool, AppError> {
            if notification.attempts() > 0 {
                return Err(AppError::internal("saving the delivery failed"));
            }
            let Message::Email(email) = notification.message();
            if email.to().as_str() == "grace@example.com" {
                return Err(AppError::internal("releasing the lease failed"));
            }
            self.0.update(notification, lease, now).await
        }
    }

    #[tokio::test]
    async fn shutdown_before_claim_leaves_the_outbox_untouched() {
        let outbox = Arc::new(FailingOutbox::default());
        QueueEmail::new(outbox.clone(), Arc::new(SystemClock))
            .execute(QueueEmailInput {
                to: "grace@example.com".to_owned(),
                subject: "Hello".to_owned(),
                body: "Hi".to_owned(),
            })
            .await
            .unwrap();
        let due_at = outbox.0.all()[0].next_attempt_at();
        let mailbox = Arc::new(InMemoryMailbox::default());
        let deliver =
            DeliverDueNotifications::new(outbox.clone(), mailbox.clone(), Arc::new(SystemClock));

        assert_eq!(
            deliver.execute_until(|| true).await.unwrap(),
            DeliveryReport::default()
        );
        assert_eq!(outbox.0.all()[0].next_attempt_at(), due_at);
        assert!(mailbox.take().is_empty());
    }

    #[tokio::test]
    async fn a_failed_save_releases_untouched_notifications_even_if_one_release_fails() {
        let outbox = Arc::new(FailingOutbox::default());
        // Give the rows distinct due times to fix the order in which they are claimed.
        let now = SystemClock.now() - TimeDelta::minutes(1);
        for (to, offset) in ["ada@example.com", "grace@example.com", "edsger@example.com"]
            .into_iter()
            .zip(0..3)
        {
            let enqueue = QueueEmail::new(
                outbox.clone(),
                Arc::new(kernel::FixedClock(now + TimeDelta::seconds(offset))),
            );
            enqueue
                .execute(QueueEmailInput {
                    to: to.to_owned(),
                    subject: "Hello".to_owned(),
                    body: "Hi".to_owned(),
                })
                .await
                .unwrap();
        }

        let mailbox = Arc::new(InMemoryMailbox::default());
        let deliver =
            DeliverDueNotifications::new(outbox.clone(), mailbox.clone(), Arc::new(SystemClock));
        let error = deliver.execute().await.unwrap_err();

        assert_eq!(
            std::error::Error::source(&error).unwrap().to_string(),
            "saving the delivery failed"
        );
        let sent = mailbox.take();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].to().as_str(), "ada@example.com");
        let now = SystemClock.now();
        for notification in outbox.0.all() {
            let Message::Email(email) = notification.message();
            assert_eq!(notification.attempts(), 0);
            assert_eq!(
                notification.is_due(now),
                email.to().as_str() == "edsger@example.com"
            );
        }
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

    /// Hands each email to the mailbox, and is told to stop by the first.
    struct StopsAtTheFirst {
        mailbox: InMemoryMailbox,
        stop: Arc<std::sync::atomic::AtomicBool>,
    }

    #[async_trait]
    impl EmailSender for StopsAtTheFirst {
        async fn send(
            &self,
            email: &Email,
            deadline: std::time::Instant,
        ) -> Result<(), DeliveryError> {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            self.mailbox.send(email, deadline).await
        }
    }

    #[tokio::test]
    async fn told_to_stop_it_sends_the_email_in_hand_and_gives_the_rest_back_due_at_once() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        for to in ["ada@example.com", "grace@example.com", "edsger@example.com"] {
            queue(&outbox, to).await;
        }
        let mailbox = InMemoryMailbox::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let deliver = DeliverDueNotifications::new(
            outbox.clone(),
            Arc::new(StopsAtTheFirst {
                mailbox: mailbox.clone(),
                stop: stop.clone(),
            }),
            Arc::new(SystemClock),
        );

        let report = deliver
            .execute_until(|| stop.load(std::sync::atomic::Ordering::SeqCst))
            .await
            .unwrap();

        assert_eq!(report.attempted(), 1);
        assert_eq!(report.sent, 1);
        assert_eq!(mailbox.take().len(), 1);
        let rest: Vec<_> = outbox
            .all()
            .into_iter()
            .filter(|stored| stored.status() == NotificationStatus::Pending)
            .collect();
        assert_eq!(rest.len(), 2);
        assert!(
            rest.iter()
                .all(|stored| stored.is_due(SystemClock.now()) && stored.attempts() == 0),
            "due at once, with no try counted"
        );
        // The next run, here or on another worker, sends them.
        assert_eq!(deliver.execute().await.unwrap().sent, 2);
        assert_eq!(mailbox.take().len(), 2);
    }
}
