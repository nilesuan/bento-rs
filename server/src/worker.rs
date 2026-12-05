use std::time::Duration;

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

/// Delivers queued notifications until `shutdown` turns true, then
/// finishes the batch in hand, beating `heartbeat` each time round.
/// `bento serve` runs it beside the HTTP server. Each instance runs one;
/// leases in the outbox keep them from sending the same notification
/// twice.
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
        while let Some(report) = deliver_batch(&deliver, &deliveries).await {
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

async fn deliver_batch(
    deliver: &DeliverDueNotifications,
    deliveries: &Deliveries,
) -> Option<DeliveryReport> {
    match deliver.execute().await {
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
            tracing::error!(error = ?err, "delivering notifications failed");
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
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };

    use super::*;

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
