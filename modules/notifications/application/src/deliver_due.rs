use std::{
    future::{pending, poll_fn},
    pin::pin,
    sync::Arc,
    task::Poll,
    time::Duration,
};

use kernel::{AppError, Clock, TimeDelta};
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

    /// Counts `notification`, whose outcome was just saved, and logs it
    /// unless it was sent. The reason stays in `last_error`, out of the
    /// log: a mail server's reply often repeats the recipient's address.
    fn record(&mut self, notification: &Notification) {
        let id = notification.id();
        let attempts = notification.attempts();
        match notification.status() {
            NotificationStatus::Sent => self.sent += 1,
            NotificationStatus::Pending => {
                self.retrying += 1;
                tracing::warn!(
                    notification = %id,
                    attempts,
                    next_attempt_at = %notification.next_attempt_at(),
                    "a delivery failed and will be tried again; its reason is in last_error"
                );
            }
            NotificationStatus::Failed => {
                self.failed += 1;
                tracing::error!(
                    notification = %id,
                    attempts,
                    "a notification was given up on; its reason is in last_error"
                );
            }
        }
    }
}

/// Delivers the notifications that are due, up to [`Self::BATCH_SIZE`] per
/// run, and records each outcome. `server` runs it every few seconds.
///
/// A notification is leased while it is being delivered, so several server
/// instances can run this side by side. Each try counts as it starts: the
/// count is saved before the send, so that a try whose outcome is never
/// saved, as when the process stops mid-send, counts too, and a
/// notification whose tries all end so is given up on, unsent, after
/// [`Notification::MAX_ATTEMPTS`] of them. Each is held through its send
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
    /// that then died is retried after this, and the try that the worker
    /// started counts. `server` reads it to know how long a batch may keep
    /// the worker.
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
            // The try counts as it starts, saved before the send, so that
            // one whose outcome is never saved counts too. One claimed again
            // after its last try, which never ended, is given up on instead,
            // unsent.
            let send = notification.start_try();
            match self
                .notifications
                .update(&notification, lease, self.clock.now())
                .await
            {
                Ok(true) => {}
                // No longer ours: its lease ran out, or it was deleted.
                Ok(false) => continue,
                Err(err) => return Err(self.end_batch(err, due, &stop, timer).await),
            }
            if !send {
                report.record(&notification);
                continue;
            }
            // Erasing its recipient may have deleted it since its try was
            // counted (ADR 0042): send it only if it is still there, and
            // still ours, and hold it until the send has ended, so that an
            // erasure that comes meanwhile waits for the send.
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
            match self
                .notifications
                .update(&notification, lease, self.clock.now())
                .await
            {
                Ok(true) => report.record(&notification),
                Ok(false) => {}
                Err(err) => return Err(self.end_batch(err, due, &stop, timer).await),
            }
        }
        Ok(report)
    }

    /// Ends the batch at the outbox's error `err`, and returns it. Told to
    /// stop, it gives `rest` back even so, rather than leave it to its
    /// lease. The email in hand keeps its own: it was tried, or its count
    /// may have been saved.
    async fn end_batch<F: Future<Output = ()>>(
        &self,
        err: AppError,
        rest: impl Iterator<Item = Notification>,
        stop: impl Fn() -> bool,
        timer: impl FnOnce(Duration) -> F,
    ) -> AppError {
        if stop()
            && let Err(also) = self.give_back(rest, timer).await
        {
            tracing::warn!(
                error = ?also,
                "told to stop, could not give the rest of the batch back; it is due once its lease runs out"
            );
        }
        err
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
    use kernel::{SystemClock, Timestamp};
    use notifications_domain::{DeliveryError, Email};
    use notifications_infrastructure::{InMemoryMailbox, InMemoryNotificationRepository};

    use super::*;
    use crate::{QueueEmail, QueueEmailInput};

    async fn queue(outbox: &Arc<InMemoryNotificationRepository>, to: &str) {
        queue_at(outbox, to, SystemClock.now()).await;
    }

    async fn queue_at(outbox: &Arc<InMemoryNotificationRepository>, to: &str, at: Timestamp) {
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
            fn now(&self) -> Timestamp {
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

    /// Starts each send and never ends it, as a process that stops in the
    /// middle of a send: it counts the sends, and tells `sending` of each.
    #[derive(Default)]
    struct StopsMidSend {
        sends: std::sync::atomic::AtomicUsize,
        sending: tokio::sync::Notify,
    }

    #[async_trait]
    impl EmailSender for StopsMidSend {
        async fn send(
            &self,
            _email: &Email,
            _deadline: std::time::Instant,
        ) -> Result<(), DeliveryError> {
            self.sends.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.sending.notify_one();
            pending().await
        }
    }

    /// The real time, moved on as far as a test asks.
    #[derive(Default)]
    struct MovingClock(std::sync::Mutex<TimeDelta>);

    impl MovingClock {
        fn advance(&self, by: TimeDelta) {
            *self.0.lock().unwrap() += by;
        }
    }

    impl Clock for MovingClock {
        fn now(&self) -> Timestamp {
            SystemClock.now() + *self.0.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn tries_with_no_saved_outcome_count_and_after_five_the_email_fails_unsent() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        queue(&outbox, "ada@example.com").await;
        let sender = Arc::new(StopsMidSend::default());
        let clock = Arc::new(MovingClock::default());
        let deliver = DeliverDueNotifications::new(outbox.clone(), sender.clone(), clock.clone());

        for tries in 1..=Notification::MAX_ATTEMPTS {
            // The process stops in the middle of the send: the run ends
            // there, and no outcome is saved.
            tokio::select! {
                _ = deliver.execute() => panic!("the send never ends"),
                () = sender.sending.notified() => {}
            }
            let stored = &outbox.all()[0];
            assert_eq!(
                (stored.status(), stored.attempts()),
                (NotificationStatus::Pending, tries),
                "the try counts, though its outcome was never saved"
            );
            // Claimed again once its lease has run out.
            clock.advance(DeliverDueNotifications::LEASE);
        }

        let report = deliver.execute().await.unwrap();

        assert_eq!((report.attempted(), report.failed), (1, 1));
        assert_eq!(
            sender.sends.load(std::sync::atomic::Ordering::SeqCst),
            Notification::MAX_ATTEMPTS as usize,
            "one send for each try, and none once it is out of tries"
        );
        let stored = &outbox.all()[0];
        assert_eq!(stored.status(), NotificationStatus::Failed);
        assert_eq!(stored.attempts(), Notification::MAX_ATTEMPTS);
        assert!(
            stored
                .last_error()
                .is_some_and(|error| error.starts_with("out of tries")),
            "{:?}",
            stored.last_error()
        );
        let Message::Email(email) = stored.message();
        assert_eq!(email.body(), "", "given up on, it keeps no body");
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
            _: Timestamp,
            _: Timestamp,
            _: u32,
        ) -> Result<Vec<Notification>, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn update(
            &self,
            _: &Notification,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<bool, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn hold_claimed(
            &self,
            _: notifications_domain::NotificationId,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Option<notifications_domain::DeliveryHold>, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn delete_addressed_to(
            &self,
            _: uuid::Uuid,
            _: &str,
            _: Timestamp,
        ) -> Result<u64, AppError> {
            Err(AppError::internal("the outbox cannot be reached"))
        }

        async fn delete_settled(&self, _: Timestamp, _: u32) -> Result<u64, AppError> {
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

    /// The in-memory outbox, whose update number `fails`, counted from 0,
    /// fails, as on a connection that broke. With `stalls`, the update of
    /// that number never ends, as with a database that stops answering, and
    /// it tells the `Notify` so.
    struct FailsAnUpdate {
        outbox: Arc<InMemoryNotificationRepository>,
        updates: std::sync::atomic::AtomicUsize,
        fails: usize,
        stalls: Option<(usize, Arc<tokio::sync::Notify>)>,
    }

    #[async_trait]
    impl NotificationRepository for FailsAnUpdate {
        async fn insert(&self, notification: &Notification) -> Result<(), AppError> {
            self.outbox.insert(notification).await
        }

        async fn claim_due(
            &self,
            now: Timestamp,
            lease_until: Timestamp,
            limit: u32,
        ) -> Result<Vec<Notification>, AppError> {
            self.outbox.claim_due(now, lease_until, limit).await
        }

        async fn update(
            &self,
            notification: &Notification,
            lease_until: Timestamp,
            now: Timestamp,
        ) -> Result<bool, AppError> {
            let update = self
                .updates
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if update == self.fails {
                return Err(AppError::internal("the connection broke"));
            }
            if let Some((stalls, stalled)) = &self.stalls
                && update == *stalls
            {
                stalled.notify_one();
                return pending().await;
            }
            self.outbox.update(notification, lease_until, now).await
        }

        async fn hold_claimed(
            &self,
            id: notifications_domain::NotificationId,
            lease_until: Timestamp,
            now: Timestamp,
        ) -> Result<Option<notifications_domain::DeliveryHold>, AppError> {
            self.outbox.hold_claimed(id, lease_until, now).await
        }

        async fn delete_addressed_to(
            &self,
            account_id: uuid::Uuid,
            address: &str,
            until: Timestamp,
        ) -> Result<u64, AppError> {
            self.outbox
                .delete_addressed_to(account_id, address, until)
                .await
        }

        async fn delete_settled(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
            self.outbox.delete_settled(before, limit).await
        }
    }

    #[tokio::test]
    async fn an_email_whose_try_cannot_be_counted_is_not_sent() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        for to in ["ada@example.com", "grace@example.com"] {
            queue(&outbox, to).await;
        }
        let mailbox = InMemoryMailbox::default();
        let deliver = DeliverDueNotifications::new(
            Arc::new(FailsAnUpdate {
                outbox: outbox.clone(),
                updates: 0.into(),
                fails: 0,
                stalls: None,
            }),
            Arc::new(mailbox.clone()),
            Arc::new(SystemClock),
        );

        let counting = deliver.execute().await.unwrap_err();

        assert_eq!(
            std::error::Error::source(&counting).unwrap().to_string(),
            "the connection broke"
        );
        assert!(
            mailbox.take().is_empty(),
            "the error ends the batch before its first send"
        );
        let now = SystemClock.now();
        assert!(
            outbox
                .all()
                .iter()
                .all(|stored| !stored.is_due(now) && stored.attempts() == 0),
            "both keep their leases, with no try counted"
        );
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
        // The first update counts the try of the email in hand, and the
        // second, which saves its outcome, fails; then the rest is given
        // back, and with `stall`, the second update that gives one back
        // never ends.
        let deliver = DeliverDueNotifications::new(
            Arc::new(FailsAnUpdate {
                outbox: outbox.clone(),
                updates: 0.into(),
                fails: 1,
                stalls: stalled.clone().map(|stalled| (3, stalled)),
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
        assert_eq!(
            leased
                .iter()
                .map(Notification::attempts)
                .collect::<Vec<_>>(),
            if stall { &[1, 0, 0][..] } else { &[1][..] },
            "the try of the email in hand counts, though its outcome was not saved"
        );
    }
}
