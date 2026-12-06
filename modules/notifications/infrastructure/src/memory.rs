use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use notifications_domain::{
    Message, Notification, NotificationId, NotificationRepository, NotificationStatus,
};
use uuid::Uuid;

/// [`NotificationRepository`] kept in memory, for tests and for running the
/// server without a database. Behaves like
/// [`PgNotificationRepository`](crate::PgNotificationRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryNotificationRepository {
    notifications: Arc<Mutex<Vec<Row>>>,
}

#[derive(Debug, Clone)]
struct Row {
    notification: Notification,
    delivery: Arc<tokio::sync::Mutex<()>>,
}

impl InMemoryNotificationRepository {
    /// Every notification, oldest first. For tests.
    pub fn all(&self) -> Vec<Notification> {
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|row| row.notification.clone())
            .collect()
    }
}

#[async_trait]
impl NotificationRepository for InMemoryNotificationRepository {
    async fn insert(&self, notification: &Notification) -> Result<(), AppError> {
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(Row {
                notification: notification.clone(),
                delivery: Arc::default(),
            });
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
            .map(|row| &mut row.notification)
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
        if let Some(stored) = notifications
            .iter_mut()
            .map(|row| &mut row.notification)
            .find(|stored| {
                stored.id() == notification.id()
                    && stored.status() == NotificationStatus::Pending
                    && stored.next_attempt_at() == lease_until
                    && now < lease_until
            })
        {
            *stored = notification.clone();
            return Ok(true);
        }
        Ok(false)
    }

    async fn admit_delivery(
        &self,
        id: NotificationId,
        lease_until: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<Box<dyn Send>>, AppError> {
        let lock = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|row| row.notification.id() == id)
            .map(|row| row.delivery.clone());
        let Some(lock) = lock else { return Ok(None) };
        let guard = lock.lock_owned().await;
        let now = now.max(Utc::now());
        let claimed = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|row| &row.notification)
            .any(|stored| {
                stored.id() == id
                    && stored.status() == NotificationStatus::Pending
                    && stored.next_attempt_at() == lease_until
                    && now < lease_until
            });
        Ok(claimed.then(|| Box::new(guard) as Box<dyn Send>))
    }

    async fn delete_addressed_to(
        &self,
        account_id: Uuid,
        address: &str,
        until: DateTime<Utc>,
    ) -> Result<u64, AppError> {
        let address = address.to_lowercase();
        let targets: Vec<_> = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|row| {
                let notification = &row.notification;
                let Message::Email(email) = notification.message();
                match notification.account_id() {
                    Some(id) => id == account_id,
                    None => {
                        email.to().as_str().to_lowercase() == address
                            && notification.created_at() <= until
                    }
                }
            })
            .map(|row| (row.notification.id(), row.delivery.clone()))
            .collect();
        // Every eraser acquires matching rows in insertion order.
        let mut guards = Vec::with_capacity(targets.len());
        let mut ids = std::collections::HashSet::new();
        for (id, lock) in targets {
            guards.push(lock.lock_owned().await);
            ids.insert(id);
        }
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before = notifications.len();
        notifications.retain(|row| !ids.contains(&row.notification.id()));
        Ok(u64::try_from(before - notifications.len()).unwrap_or(u64::MAX))
    }
}
