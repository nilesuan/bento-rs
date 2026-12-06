use std::{
    future::{pending, poll_fn},
    pin::pin,
    sync::Arc,
    task::Poll,
    time::Duration,
};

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
    /// that then died is retried after this. `server` reads it to know how
    /// long a batch may keep the worker.
    pub const LEASE: TimeDelta = TimeDelta::minutes(5);

    /// How long a worker told to stop may take to give the rest of its
    /// batch back. What it has not given back by then is due once its
    /// lease runs out.
    pub const RETURN_TIMEOUT: Duration = Duration::from_secs(5);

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
        self.execute_until(|| false, |_| pending()).await
    }

    /// As [`execute`](Self::execute), but stops between two emails once
    /// `stop` says so: the email in hand is sent and its outcome saved, and
    /// the rest of the batch is given back to the outbox, due at once, with
    /// no try counted, even when that outcome cannot be saved. Told to stop
    /// before it begins, it claims nothing. A worker told to stop thus
    /// waits for one send at most, not for a batch, which may take up to
    /// its lease.
    ///
    /// Giving the rest back takes [`RETURN_TIMEOUT`](Self::RETURN_TIMEOUT)
    /// at most, as `timer` measures it: `timer(duration)` ends once
    /// `duration` has passed, as `tokio::time::sleep` does. The caller
    /// brings the timer, since this layer has none (rule 2), and the
    /// outbox's port takes no deadline.
    pub async fn execute_until<F: Future<Output = ()>>(
        &self,
        stop: impl Fn() -> bool,
        timer: impl FnOnce(Duration) -> F,
    ) -> Result<DeliveryReport, AppError> {
        // As when the worker's poll and its stop come at once.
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
                self.give_back(std::iter::once(notification).chain(due), timer)
                    .await?;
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
            let saved = match self
                .notifications
                .update(&notification, lease, self.clock.now())
                .await
            {
                Ok(saved) => saved,
                Err(err) => {
                    // The error ends the batch. Told to stop, the rest of it
                    // goes back even so, rather than wait for its lease; the
                    // email in hand was tried, so it keeps its own.
                    if stop()
                        && let Err(also) = self.give_back(due, timer).await
                    {
                        tracing::warn!(
                            error = ?also,
                            "told to stop, could not give the rest of the batch back; it is due once its lease runs out"
                        );
                    }
                    return Err(err);
                }
            };
            if !saved {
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

    /// Gives `notifications`, claimed and not tried, back to the outbox:
    /// each one's lease ends now, so it is due at once, and no try is
    /// counted. One whose lease has run out meanwhile is due already, and
    /// is left as it is. It stops at the first update that fails, and once
    /// `timer` ends, [`RETURN_TIMEOUT`](Self::RETURN_TIMEOUT) after it
    /// began, leaving the rest to their leases: the outbox most likely
    /// cannot be reached, or does not answer, and a stopping worker has no
    /// time to wait for it.
    async fn give_back<F: Future<Output = ()>>(
        &self,
        notifications: impl Iterator<Item = Notification>,
        timer: impl FnOnce(Duration) -> F,
    ) -> Result<(), AppError> {
        let mut deadline = pin!(timer(Self::RETURN_TIMEOUT));
        let mut given_back = 0;
        for mut notification in notifications {
            let lease = notification.next_attempt_at();
            let now = self.clock.now();
            // A lease that ends now: due again at once.
            notification.lease(now);
            let mut update = pin!(self.notifications.update(&notification, lease, now));
            let released = poll_fn(|cx| {
                if deadline.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Err(AppError::internal(format!(
                        "the rest of the batch was not given back within {:?}",
                        Self::RETURN_TIMEOUT
                    ))));
                }
                update.as_mut().poll(cx)
            })
            .await?;
            if released {
                given_back += 1;
            }
        }
        tracing::info!(
            given_back,
            "told to stop: the rest of the batch is given back, due at once"
        );
        Ok(())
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
            .execute_until(
                || stop.load(std::sync::atomic::Ordering::SeqCst),
                tokio::time::sleep,
            )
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

    /// An outbox that cannot be reached.
    struct UnreachableOutbox;

    #[async_trait]
    impl NotificationRepository for UnreachableOutbox {
        async fn insert(&self, _: &Notification) -> Result<(), AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn claim_due(
            &self,
            _: chrono::DateTime<chrono::Utc>,
            _: chrono::DateTime<chrono::Utc>,
            _: u32,
        ) -> Result<Vec<Notification>, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn update(
            &self,
            _: &Notification,
            _: chrono::DateTime<chrono::Utc>,
            _: chrono::DateTime<chrono::Utc>,
        ) -> Result<bool, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn hold_claimed(
            &self,
            _: notifications_domain::NotificationId,
            _: chrono::DateTime<chrono::Utc>,
            _: chrono::DateTime<chrono::Utc>,
        ) -> Result<Option<notifications_domain::DeliveryHold>, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn delete_addressed_to(
            &self,
            _: uuid::Uuid,
            _: &str,
            _: chrono::DateTime<chrono::Utc>,
        ) -> Result<u64, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn delete_settled(
            &self,
            _: chrono::DateTime<chrono::Utc>,
            _: u32,
        ) -> Result<u64, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }
    }

    #[tokio::test]
    async fn told_to_stop_before_it_begins_it_claims_nothing() {
        let deliver = DeliverDueNotifications::new(
            Arc::new(UnreachableOutbox),
            Arc::new(InMemoryMailbox::default()),
            Arc::new(SystemClock),
        );

        let report = deliver
            .execute_until(|| true, tokio::time::sleep)
            .await
            .unwrap();

        assert_eq!(report.attempted(), 0);
    }

    /// The in-memory outbox, whose first update fails, as on a connection
    /// that broke. With `stalled`, its third never ends, as with a database
    /// that stops answering, and it tells `stalled` so.
    struct FailsTheFirstUpdate {
        outbox: Arc<InMemoryNotificationRepository>,
        updates: std::sync::atomic::AtomicUsize,
        stalled: Option<Arc<tokio::sync::Notify>>,
    }

    #[async_trait]
    impl NotificationRepository for FailsTheFirstUpdate {
        async fn insert(&self, notification: &Notification) -> Result<(), AppError> {
            self.outbox.insert(notification).await
        }

        async fn claim_due(
            &self,
            now: chrono::DateTime<chrono::Utc>,
            lease_until: chrono::DateTime<chrono::Utc>,
            limit: u32,
        ) -> Result<Vec<Notification>, AppError> {
            self.outbox.claim_due(now, lease_until, limit).await
        }

        async fn update(
            &self,
            notification: &Notification,
            lease_until: chrono::DateTime<chrono::Utc>,
            now: chrono::DateTime<chrono::Utc>,
        ) -> Result<bool, AppError> {
            let update = self
                .updates
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match (update, &self.stalled) {
                (0, _) => return Err(AppError::internal("the connection broke")),
                (2, Some(stalled)) => {
                    stalled.notify_one();
                    return pending().await;
                }
                _ => {}
            }
            self.outbox.update(notification, lease_until, now).await
        }

        async fn hold_claimed(
            &self,
            id: notifications_domain::NotificationId,
            lease_until: chrono::DateTime<chrono::Utc>,
            now: chrono::DateTime<chrono::Utc>,
        ) -> Result<Option<notifications_domain::DeliveryHold>, AppError> {
            self.outbox.hold_claimed(id, lease_until, now).await
        }

        async fn delete_addressed_to(
            &self,
            account_id: uuid::Uuid,
            address: &str,
            until: chrono::DateTime<chrono::Utc>,
        ) -> Result<u64, AppError> {
            self.outbox
                .delete_addressed_to(account_id, address, until)
                .await
        }

        async fn delete_settled(
            &self,
            before: chrono::DateTime<chrono::Utc>,
            limit: u32,
        ) -> Result<u64, AppError> {
            self.outbox.delete_settled(before, limit).await
        }
    }

    #[tokio::test]
    async fn told_to_stop_it_gives_the_rest_back_even_when_the_email_in_hand_is_not_saved() {
        assert_failed_save(false).await;
    }

    #[tokio::test]
    async fn giving_back_ends_with_the_timer_and_leaves_the_rest_to_their_leases() {
        assert_failed_save(true).await;
    }

    /// Told to stop, the save of the email in hand fails, and the rest of
    /// the batch is given back. With `stall`, the outbox stops answering
    /// after one is given back, and the timer ends as it does.
    async fn assert_failed_save(stall: bool) {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        for to in [
            "ada@example.com",
            "grace@example.com",
            "edsger@example.com",
            "alan@example.com",
        ] {
            queue(&outbox, to).await;
        }
        let mailbox = InMemoryMailbox::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stalled = stall.then(|| Arc::new(tokio::sync::Notify::new()));
        let deliver = DeliverDueNotifications::new(
            Arc::new(FailsTheFirstUpdate {
                outbox: outbox.clone(),
                updates: 0.into(),
                stalled: stalled.clone(),
            }),
            Arc::new(StopsAtTheFirst {
                mailbox: mailbox.clone(),
                stop: stop.clone(),
            }),
            Arc::new(SystemClock),
        );

        let saving = deliver
            .execute_until(
                || stop.load(std::sync::atomic::Ordering::SeqCst),
                |_| async move {
                    if let Some(stalled) = stalled {
                        stalled.notified().await;
                    } else {
                        pending::<()>().await;
                    }
                },
            )
            .await
            .unwrap_err();

        assert_eq!(
            std::error::Error::source(&saving).unwrap().to_string(),
            "the connection broke"
        );
        assert_eq!(mailbox.take().len(), 1);
        let now = SystemClock.now();
        let (due, leased): (Vec<_>, Vec<_>) = outbox
            .all()
            .into_iter()
            .partition(|stored| stored.is_due(now));
        assert_eq!(
            due.len(),
            if stall { 1 } else { 3 },
            "those given back are due at once"
        );
        assert!(
            due.iter().all(|stored| stored.attempts() == 0),
            "with no try counted"
        );
        // It was sent: it is tried again once its lease runs out, as an
        // email cut short.
        assert_eq!(
            leased.len(),
            if stall { 3 } else { 1 },
            "the email in hand, and those not given back, keep their leases"
        );
    }
}
