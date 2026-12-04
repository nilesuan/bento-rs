use std::time::Duration;

use notifications_application::{DeliverDueNotifications, DeliveryReport};
use tokio::{sync::watch, time::MissedTickBehavior};

/// How often the worker looks for notifications to deliver.
pub const POLL_INTERVAL: Duration = Duration::from_secs(5);

/// Delivers queued notifications until `shutdown` turns true, then
/// finishes the batch in hand. `bento serve` runs it beside the HTTP
/// server. Each instance runs one; leases in the outbox keep them from
/// sending the same notification twice.
pub async fn deliver_notifications(
    deliver: DeliverDueNotifications,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(POLL_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = shutdown.changed() => break,
        }
        // A full batch means there is a backlog: keep going.
        while let Some(report) = deliver_batch(&deliver).await {
            if report.attempted() < DeliverDueNotifications::BATCH_SIZE as usize
                || *shutdown.borrow()
            {
                break;
            }
        }
    }
    tracing::info!("notification worker stopped");
}

async fn deliver_batch(deliver: &DeliverDueNotifications) -> Option<DeliveryReport> {
    match deliver.execute().await {
        Ok(report) => {
            if report.attempted() > 0 {
                tracing::info!(
                    sent = report.sent,
                    retrying = report.retrying,
                    failed = report.failed,
                    "delivered notifications"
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
