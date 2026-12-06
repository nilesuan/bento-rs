use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use notifications_domain::{Message, Notification, NotificationRepository};

/// [`NotificationRepository`] kept in memory, for tests and for running the
/// server without a database. Behaves like
/// [`PgNotificationRepository`](crate::PgNotificationRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryNotificationRepository {
    delivery: Arc<tokio::sync::RwLock<()>>,
    notifications: Arc<Mutex<Vec<Notification>>>,
}

impl InMemoryNotificationRepository {
    /// Every notification, oldest first. For tests.
    pub fn all(&self) -> Vec<Notification> {
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl NotificationRepository for InMemoryNotificationRepository {
    async fn admit_delivery(&self, n: &Notification) -> Result<Option<Box<dyn Send>>, AppError> {
        let guard = self.delivery.clone().read_owned().await;
        let rows = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(rows
            .iter()
            .any(|row| {
                row.id() == n.id()
                    && row.status() == notifications_domain::NotificationStatus::Pending
                    && row.next_attempt_at() == n.next_attempt_at()
                    && row.next_attempt_at() > Utc::now()
            })
            .then(|| Box::new(guard) as Box<dyn Send>))
    }

    async fn insert(&self, notification: &Notification) -> Result<(), AppError> {
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(notification.clone());
        Ok(())
    }

    async fn claim_due(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<Notification>, AppError> {
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut due: Vec<&mut Notification> = notifications
            .iter_mut()
            .filter(|notification| notification.is_due(now))
            .collect();
        due.sort_by_key(|notification| (notification.next_attempt_at(), notification.id()));
        Ok(due
            .into_iter()
            .take(limit as usize)
            .map(|notification| {
                notification.lease(lease_until);
                notification.clone()
            })
            .collect())
    }

    async fn update(
        &self,
        notification: &Notification,
        lease_until: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, AppError> {
        // Like Postgres, which also checks its own clock: a worker that read
        // `now` before the lease ended may save after it did.
        let now = now.max(Utc::now());
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(stored) = notifications.iter_mut().find(|stored| {
            stored.id() == notification.id()
                && stored.status() == notifications_domain::NotificationStatus::Pending
                && stored.next_attempt_at() == lease_until
                && now < lease_until
        }) {
            *stored = notification.clone();
            return Ok(true);
        }
        Ok(false)
    }

    async fn delete_addressed_to(
        &self,
        account_id: uuid::Uuid,
        address: &str,
        until: DateTime<Utc>,
    ) -> Result<u64, AppError> {
        let _exclusive = self.delivery.write().await;
        let address = address.to_lowercase();
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before = notifications.len();
        notifications.retain(|notification| {
            let Message::Email(email) = notification.message();
            match notification.account_id() {
                Some(id) => id != account_id,
                None => {
                    email.to().as_str().to_lowercase() != address
                        || notification.created_at() > until
                }
            }
        });
        Ok(u64::try_from(before - notifications.len()).unwrap_or(u64::MAX))
    }
}
