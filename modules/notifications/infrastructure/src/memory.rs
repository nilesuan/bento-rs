use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use notifications_domain::{
    DeliveryHold, Message, Notification, NotificationId, NotificationRepository, NotificationStatus,
};
use uuid::Uuid;

/// [`NotificationRepository`] kept in memory, for tests and for running the
/// server without a database. Behaves like
/// [`PgNotificationRepository`](crate::PgNotificationRepository).
#[derive(Debug, Clone, Default)]
pub struct InMemoryNotificationRepository {
    notifications: Arc<Mutex<Vec<Notification>>>,
    /// Each notification's lock, as Postgres has each row's: a worker holds
    /// one through its send, and deleting the notification takes it too.
    locks: Arc<Mutex<HashMap<NotificationId, Arc<tokio::sync::Mutex<()>>>>>,
}

impl InMemoryNotificationRepository {
    /// Every notification, oldest first. For tests.
    pub fn all(&self) -> Vec<Notification> {
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn lock_of(&self, id: NotificationId) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id)
            .or_default()
            .clone()
    }

    fn forget_locks(&self, ids: impl IntoIterator<Item = NotificationId>) {
        let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
        for id in ids {
            locks.remove(&id);
        }
    }
}

#[async_trait]
impl NotificationRepository for InMemoryNotificationRepository {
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
        // A write, so it waits for a send that holds the notification, as
        // Postgres waits for the row's lock.
        let exists = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|stored| stored.id() == notification.id());
        let _held = if exists {
            Some(self.lock_of(notification.id()).lock_owned().await)
        } else {
            None
        };
        // Like Postgres, which also checks its own clock: a worker that read
        // `now` before the lease ended may save after it did.
        let now = now.max(Utc::now());
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(stored) = notifications.iter_mut().find(|stored| {
            stored.id() == notification.id()
                && stored.status() == NotificationStatus::Pending
                && stored.next_attempt_at() == lease_until
                && now < lease_until
        }) {
            *stored = notification.clone();
            return Ok(true);
        }
        Ok(false)
    }

    async fn hold_claimed(
        &self,
        id: NotificationId,
        lease_until: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<DeliveryHold>, AppError> {
        // Nothing to hold once it is gone. Else its lock, which deleting it
        // takes too, as Postgres holds the row's; then the check, against
        // its own clock too, as `update` does.
        let exists = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|stored| stored.id() == id);
        if !exists {
            return Ok(None);
        }
        let held = self.lock_of(id).lock_owned().await;
        let now = now.max(Utc::now());
        let claimed = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|stored| {
                stored.id() == id
                    && stored.status() == NotificationStatus::Pending
                    && stored.next_attempt_at() == lease_until
                    && now < lease_until
            });
        Ok(claimed.then(|| Box::new(held) as DeliveryHold))
    }

    async fn delete_addressed_to(
        &self,
        account_id: Uuid,
        address: &str,
        until: DateTime<Utc>,
    ) -> Result<u64, AppError> {
        let address = address.to_lowercase();
        let theirs = |notification: &Notification| {
            let Message::Email(email) = notification.message();
            match notification.account_id() {
                Some(id) => id == account_id,
                None => {
                    email.to().as_str().to_lowercase() == address
                        && notification.created_at() <= until
                }
            }
        };
        // What is theirs now, as a statement sees it: each one's lock, in
        // the order of their ids, so that a worker's send of one ends
        // before it goes, and deletions that run at once never wait for
        // each other in a circle.
        let mut ids: Vec<NotificationId> = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|notification| theirs(notification))
            .map(Notification::id)
            .collect();
        ids.sort_unstable();
        let mut held = Vec::with_capacity(ids.len());
        for id in &ids {
            held.push(self.lock_of(*id).lock_owned().await);
        }
        let deleted = {
            let mut notifications = self
                .notifications
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let before = notifications.len();
            notifications.retain(|notification| ids.binary_search(&notification.id()).is_err());
            before - notifications.len()
        };
        self.forget_locks(ids);
        Ok(u64::try_from(deleted).unwrap_or(u64::MAX))
    }

    async fn delete_settled(&self, before: DateTime<Utc>, limit: u32) -> Result<u64, AppError> {
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut settled: Vec<_> = notifications
            .iter()
            .filter_map(|notification| {
                let at = notification.settled_by()?;
                (at < before).then_some((at, notification.id()))
            })
            .collect();
        settled.sort_unstable();
        settled.truncate(limit as usize);
        notifications
            .retain(|notification| !settled.iter().any(|(_, id)| *id == notification.id()));
        drop(notifications);
        self.forget_locks(settled.iter().map(|(_, id)| *id));
        Ok(settled.len() as u64)
    }
}
