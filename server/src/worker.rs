use std::{error::Error as _, time::Duration};

use notifications_application::{DeliverDueNotifications, DeliveryReport};
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Meter},
};
use tokio::{sync::watch, time::MissedTickBehavior};

use crate::Heartbeat;

/// How often the worker looks for notifications to deliver.
pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// The heartbeat of [`deliver_notifications`]. It goes round at least
/// every [`POLL_INTERVAL`], after a batch, which ends within its lease
/// (`DeliverDueNotifications::LEASE`, 5 minutes); a minute more for the
/// outbox's writes, and it counts as stuck.
pub fn notification_heartbeat() -> Heartbeat {
    let lease = DeliverDueNotifications::LEASE
        .to_std()
        .expect("a lease is positive");
    Heartbeat::new(
        "the notification worker",
        lease + POLL_INTERVAL + Duration::from_secs(60),
    )
}

/// Delivers queued notifications until `shutdown` turns true, beating
/// `heartbeat` each time round. Then it sends the email in hand, gives the
/// rest of its batch back to the outbox, due at once, within
/// `DeliverDueNotifications::RETURN_TIMEOUT`, and returns: it waits for one
/// send at most, not for a batch. `bento work` runs it, and so does
/// `bento serve` while `APP_RUN_WORKERS` is true. Each instance runs one;
/// leases in the outbox keep them from sending the same notification twice.
pub async fn deliver_notifications(
    deliver: DeliverDueNotifications,
    mut shutdown: watch::Receiver<bool>,
    heartbeat: Heartbeat,
) {
    let _running = heartbeat.running();
    let deliveries = Deliveries::new(&global::meter(env!("CARGO_PKG_NAME")));
    let mut interval = tokio::time::interval(POLL_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = shutdown.changed() => break,
        }
        heartbeat.beat();
        // A full batch means there is a backlog: keep going.
        while let Some(report) = deliver_batch(&deliver, &deliveries, &shutdown).await {
            heartbeat.beat();
            if report.attempted() < DeliverDueNotifications::BATCH_SIZE as usize
                || *shutdown.borrow()
            {
                break;
            }
        }
    }
    tracing::info!("notification worker stopped");
}

/// One batch, which stops between two emails once `shutdown` turns true.
async fn deliver_batch(
    deliver: &DeliverDueNotifications,
    deliveries: &Deliveries,
    shutdown: &watch::Receiver<bool>,
) -> Option<DeliveryReport> {
    match deliver
        .execute_until(|| *shutdown.borrow(), tokio::time::sleep)
        .await
    {
        Ok(report) => {
            deliveries.count(&report);
            if report.attempted() > 0 {
                tracing::info!(
                    sent = report.sent,
                    retrying = report.retrying,
                    failed = report.failed,
                    "notification delivery run"
                );
            }
            Some(report)
        }
        Err(err) => {
            tracing::error!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                "delivering notifications failed"
            );
            None
        }
    }
}

/// The `notifications.deliveries` metric: the notifications the worker
/// tried to deliver, by `outcome`: `sent`, `retrying` (failed this time,
/// tried again later) or `failed` (for good).
struct Deliveries(Counter<u64>);

impl Deliveries {
    fn new(meter: &Meter) -> Self {
        Self(
            meter
                .u64_counter("notifications.deliveries")
                .with_unit("{notification}")
                .with_description(
                    "Notifications the worker tried to deliver, by outcome: sent, retrying or failed.",
                )
                .build(),
        )
    }

    fn count(&self, report: &DeliveryReport) {
        for (outcome, count) in [
            ("sent", report.sent),
            ("retrying", report.retrying),
            ("failed", report.failed),
        ] {
            if count > 0 {
                let count = u64::try_from(count).unwrap_or(u64::MAX);
                self.0.add(count, &[KeyValue::new("outcome", outcome)]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use async_trait::async_trait;
    use chrono::{DateTime, Utc};
    use kernel::{AppError, Clock, SystemClock, testing::TracedErrors};
    use notifications_application::{QueueEmail, QueueEmailInput};
    use notifications_domain::{
        DeliveryError, Email, EmailSender, Notification, NotificationRepository,
    };
    use notifications_infrastructure::{InMemoryMailbox, InMemoryNotificationRepository};
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };

    use super::*;

    /// Hands each email to the mailbox, and tells the worker to stop at the
    /// first, as SIGTERM would in the middle of a batch.
    struct StopsTheWorker {
        mailbox: InMemoryMailbox,
        stop: watch::Sender<bool>,
    }

    #[async_trait]
    impl EmailSender for StopsTheWorker {
        async fn send(
            &self,
            email: &Email,
            deadline: std::time::Instant,
        ) -> Result<(), DeliveryError> {
            self.stop.send_replace(true);
            self.mailbox.send(email, deadline).await
        }
    }

    #[tokio::test]
    async fn told_to_stop_in_a_batch_it_sends_the_email_in_hand_and_returns() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let queue = QueueEmail::new(outbox.clone(), Arc::new(SystemClock));
        for to in ["ada@example.com", "grace@example.com", "edsger@example.com"] {
            queue
                .execute(QueueEmailInput {
                    account_id: None,
                    to: to.to_owned(),
                    subject: "Hello".to_owned(),
                    body: "Hi".to_owned(),
                })
                .await
                .unwrap();
        }
        let mailbox = InMemoryMailbox::default();
        let (stop, stopped) = watch::channel(false);
        let deliver = DeliverDueNotifications::new(
            outbox.clone(),
            Arc::new(StopsTheWorker {
                mailbox: mailbox.clone(),
                stop,
            }),
            Arc::new(SystemClock),
        );

        tokio::time::timeout(
            Duration::from_secs(10),
            deliver_notifications(deliver, stopped, notification_heartbeat()),
        )
        .await
        .expect("it returned");

        assert_eq!(mailbox.take().len(), 1, "the email in hand, and no other");
        let now = SystemClock.now();
        let due = outbox
            .all()
            .iter()
            .filter(|stored| stored.is_due(now))
            .count();
        assert_eq!(due, 2, "the rest is given back, due at once");
    }

    /// The in-memory outbox, which stops answering after two updates, as a
    /// database cut off mid-query does: its third update never ends.
    struct StopsAnswering {
        outbox: Arc<InMemoryNotificationRepository>,
        updates: AtomicUsize,
    }

    #[async_trait]
    impl NotificationRepository for StopsAnswering {
        async fn insert(&self, notification: &Notification) -> Result<(), AppError> {
            self.outbox.insert(notification).await
        }

        async fn claim_due(
            &self,
            now: DateTime<Utc>,
            lease_until: DateTime<Utc>,
            limit: u32,
        ) -> Result<Vec<Notification>, AppError> {
            self.outbox.claim_due(now, lease_until, limit).await
        }

        async fn update(
            &self,
            notification: &Notification,
            lease_until: DateTime<Utc>,
            now: DateTime<Utc>,
        ) -> Result<bool, AppError> {
            if self.updates.fetch_add(1, Ordering::SeqCst) >= 2 {
                std::future::pending::<()>().await;
            }
            self.outbox.update(notification, lease_until, now).await
        }

        async fn hold_claimed(
            &self,
            id: notifications_domain::NotificationId,
            lease_until: DateTime<Utc>,
            now: DateTime<Utc>,
        ) -> Result<Option<notifications_domain::DeliveryHold>, AppError> {
            self.outbox.hold_claimed(id, lease_until, now).await
        }

        async fn delete_addressed_to(
            &self,
            account_id: uuid::Uuid,
            address: &str,
            until: DateTime<Utc>,
        ) -> Result<u64, AppError> {
            self.outbox
                .delete_addressed_to(account_id, address, until)
                .await
        }

        async fn delete_settled(&self, before: DateTime<Utc>, limit: u32) -> Result<u64, AppError> {
            self.outbox.delete_settled(before, limit).await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn told_to_stop_it_gives_the_batch_back_for_five_seconds_at_most() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let queue = QueueEmail::new(outbox.clone(), Arc::new(SystemClock));
        for to in [
            "ada@example.com",
            "grace@example.com",
            "edsger@example.com",
            "alan@example.com",
        ] {
            queue
                .execute(QueueEmailInput {
                    account_id: None,
                    to: to.to_owned(),
                    subject: "Hello".to_owned(),
                    body: "Hi".to_owned(),
                })
                .await
                .unwrap();
        }
        let mailbox = InMemoryMailbox::default();
        let (stop, stopped) = watch::channel(false);
        // The first update saves the email in hand, the second gives one
        // back, and the third never ends.
        let deliver = DeliverDueNotifications::new(
            Arc::new(StopsAnswering {
                outbox: outbox.clone(),
                updates: AtomicUsize::new(0),
            }),
            Arc::new(StopsTheWorker {
                mailbox: mailbox.clone(),
                stop,
            }),
            Arc::new(SystemClock),
        );
        let started = tokio::time::Instant::now();

        tokio::time::timeout(
            Duration::from_secs(60),
            deliver_notifications(deliver, stopped, notification_heartbeat()),
        )
        .await
        .expect("it returned");

        let took = started.elapsed();
        let bound = DeliverDueNotifications::RETURN_TIMEOUT;
        assert!(
            took >= bound && took < bound + Duration::from_secs(1),
            "{took:?}"
        );
        assert_eq!(mailbox.take().len(), 1, "the email in hand, and no other");
        let now = SystemClock.now();
        let due = outbox
            .all()
            .iter()
            .filter(|stored| stored.is_due(now))
            .count();
        assert_eq!(due, 1, "the one given back; two keep their leases");
    }

    /// An outbox that does not answer.
    struct Down;

    fn down() -> AppError {
        AppError::internal(std::io::Error::other("connection reset"))
    }

    #[async_trait]
    impl NotificationRepository for Down {
        async fn insert(&self, _: &Notification) -> Result<(), AppError> {
            Err(down())
        }

        async fn claim_due(
            &self,
            _: DateTime<Utc>,
            _: DateTime<Utc>,
            _: u32,
        ) -> Result<Vec<Notification>, AppError> {
            Err(down())
        }

        async fn update(
            &self,
            _: &Notification,
            _: DateTime<Utc>,
            _: DateTime<Utc>,
        ) -> Result<bool, AppError> {
            Err(down())
        }

        async fn hold_claimed(
            &self,
            _: notifications_domain::NotificationId,
            _: DateTime<Utc>,
            _: DateTime<Utc>,
        ) -> Result<Option<notifications_domain::DeliveryHold>, AppError> {
            Err(down())
        }

        async fn delete_addressed_to(
            &self,
            _: uuid::Uuid,
            _: &str,
            _: DateTime<Utc>,
        ) -> Result<u64, AppError> {
            Err(down())
        }

        async fn delete_settled(&self, _: DateTime<Utc>, _: u32) -> Result<u64, AppError> {
            Err(down())
        }
    }

    /// Error trackers tell failures apart by the error, and a JSON log
    /// keeps only its message: the rest is in `details`.
    #[tokio::test]
    async fn a_batch_that_fails_is_logged_with_its_cause_as_the_error() {
        let traced = TracedErrors::start();
        let deliver = DeliverDueNotifications::new(
            Arc::new(Down),
            Arc::new(InMemoryMailbox::default()),
            Arc::new(SystemClock),
        );
        let deliveries = Deliveries::new(&global::meter("test"));
        let (_stop, stopped) = watch::channel(false);

        assert!(
            deliver_batch(&deliver, &deliveries, &stopped)
                .await
                .is_none()
        );

        let events = traced.events();
        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert_eq!(event.message, "delivering notifications failed");
        assert_eq!(event.errors["error"], ["connection reset"]);
        let details = &event.fields["details"];
        assert!(
            details.contains("Internal") && details.contains("connection reset"),
            "{details}"
        );
    }

    #[test]
    fn deliveries_are_counted_by_outcome() {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let deliveries = Deliveries::new(&provider.meter("test"));

        deliveries.count(&DeliveryReport {
            sent: 3,
            retrying: 1,
            failed: 0,
        });
        deliveries.count(&DeliveryReport {
            sent: 2,
            retrying: 0,
            failed: 1,
        });
        provider.force_flush().unwrap();

        let mut counts = Vec::new();
        for resource in exporter.get_finished_metrics().unwrap() {
            for scope in resource.scope_metrics() {
                for metric in scope.metrics() {
                    assert_eq!(metric.name(), "notifications.deliveries");
                    let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                        panic!("not a sum: {metric:?}");
                    };
                    for point in sum.data_points() {
                        let outcome: Vec<_> = point
                            .attributes()
                            .map(|kv| format!("{}={}", kv.key, kv.value))
                            .collect();
                        counts.push((outcome.join(","), point.value()));
                    }
                }
            }
        }
        counts.sort();
        assert_eq!(
            counts,
            [
                ("outcome=failed".to_owned(), 1),
                ("outcome=retrying".to_owned(), 1),
                ("outcome=sent".to_owned(), 5),
            ]
        );
    }
}
