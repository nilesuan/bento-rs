use std::sync::Arc;

use kernel::{AppError, Clock};
use notifications_domain::{Backlog, NotificationRepository};

/// Says how many emails are pending in the outbox, and for how long the one
/// queued first has waited. `framework` exports both as metrics (ADR 0112):
/// the queue's own backlog hides most emails that wait, since the job of
/// one that waits for its turn is not due. Only the system asks, so it
/// takes no actor (ADR 0033).
#[derive(Clone)]
pub struct MeasureOutbox {
    notifications: Arc<dyn NotificationRepository>,
    clock: Arc<dyn Clock>,
}

impl MeasureOutbox {
    pub fn new(notifications: Arc<dyn NotificationRepository>, clock: Arc<dyn Clock>) -> Self {
        Self {
            notifications,
            clock,
        }
    }

    pub async fn execute(&self) -> Result<Backlog, AppError> {
        self.notifications.backlog(self.clock.now()).await
    }
}

#[cfg(test)]
mod tests {
    use kernel::{FixedClock, SystemClock, TimeDelta, testing::FakeJobs};
    use notifications_infrastructure::InMemoryNotificationRepository;

    use super::*;
    use crate::{QueueEmail, QueueEmailInput};

    #[tokio::test]
    async fn an_email_waits_from_the_time_it_is_queued() {
        let outbox = Arc::new(InMemoryNotificationRepository::default());
        let queued_at = SystemClock.now();
        let measure = async |seconds| {
            let clock = FixedClock(queued_at + TimeDelta::seconds(seconds));
            let measure = MeasureOutbox::new(outbox.clone(), Arc::new(clock));
            measure.execute().await.unwrap()
        };
        assert_eq!(
            measure(0).await,
            Backlog {
                pending: 0,
                longest_wait: TimeDelta::zero()
            }
        );

        QueueEmail::new(
            outbox.clone(),
            Arc::new(FakeJobs::new()),
            Arc::new(FixedClock(queued_at)),
        )
        .execute(QueueEmailInput {
            account_id: None,
            to: "ada@example.com".to_owned(),
            subject: "Hello".to_owned(),
            body: "Hi there".to_owned(),
        })
        .await
        .unwrap();

        assert_eq!(
            measure(90).await,
            Backlog {
                pending: 1,
                longest_wait: TimeDelta::seconds(90)
            }
        );
    }
}
