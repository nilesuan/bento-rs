use std::{
    cmp::Reverse,
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use kernel::{AppError, TimeDelta, Timestamp};
use notifications_domain::{
    Backlog, Claim, DeliveryHold, EmailRecord, Message, Notification, NotificationId,
    NotificationRepository, NotificationStatus, WhichEmails,
};
use tokio::sync::OwnedMutexGuard;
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

    /// Holds the notification `id`, once whoever holds it lets go of it. It
    /// fails after `patience`, as Postgres ends a statement that waits.
    async fn hold(
        &self,
        id: NotificationId,
        patience: Duration,
    ) -> Result<OwnedMutexGuard<()>, AppError> {
        tokio::time::timeout(patience, self.lock_of(id).lock_owned())
            .await
            .map_err(|_| AppError::internal(format!("notification {id} is held")))
    }

    /// Whether a worker's send, or a deletion, holds the notification at
    /// this moment, which Postgres's `SKIP LOCKED` passes over.
    fn is_locked(&self, id: NotificationId) -> bool {
        self.lock_of(id).try_lock().is_err()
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

    async fn claim(
        &self,
        id: NotificationId,
        now: Timestamp,
        lease_until: Timestamp,
    ) -> Result<Claim, AppError> {
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(stored) = notifications.iter_mut().find(|stored| stored.id() == id) else {
            return Ok(Claim::Settled);
        };
        match stored.status() {
            NotificationStatus::Pending => {}
            NotificationStatus::Failed => return Ok(Claim::GivenUp),
            NotificationStatus::Sent => return Ok(Claim::Settled),
        }
        if !stored.is_due(now) || self.is_locked(id) {
            return Ok(Claim::NotBefore(stored.next_attempt_at()));
        }
        stored.lease(lease_until);
        Ok(Claim::Due(stored.clone()))
    }

    async fn take_overdue(
        &self,
        due_before: Timestamp,
        now: Timestamp,
        limit: u32,
    ) -> Result<Vec<NotificationId>, AppError> {
        let mut notifications = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut overdue: Vec<&mut Notification> = notifications
            .iter_mut()
            .filter(|stored| stored.is_overdue(due_before, now) && !self.is_locked(stored.id()))
            .collect();
        overdue.sort_by_key(|stored| (stored.next_attempt_at(), stored.id()));
        Ok(overdue
            .into_iter()
            .take(limit as usize)
            .map(|stored| {
                stored.lease(now);
                stored.id()
            })
            .collect())
    }

    async fn give_back_overdue(
        &self,
        ids: &[NotificationId],
        taken_at: Timestamp,
    ) -> Result<(), AppError> {
        self.notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter_mut()
            .filter(|stored| {
                ids.contains(&stored.id())
                    && stored.status() == NotificationStatus::Pending
                    && stored.next_attempt_at() == taken_at
            })
            .for_each(|stored| stored.lease(stored.created_at()));
        Ok(())
    }

    async fn update(
        &self,
        notification: &Notification,
        lease_until: Timestamp,
        now: Timestamp,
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
            Some(self.hold(notification.id(), Duration::from_secs(8)).await?)
        } else {
            None
        };
        // Like Postgres, which also checks its own clock: a worker that read
        // `now` before the lease ended may save after it did.
        let now = now.max(Timestamp::now());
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
        lease_until: Timestamp,
        now: Timestamp,
        send: TimeDelta,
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
        let held = self.hold(id, Duration::from_secs(3)).await?;
        let now = now.max(Timestamp::now());
        let claimed = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|stored| {
                stored.id() == id
                    && stored.status() == NotificationStatus::Pending
                    && stored.next_attempt_at() == lease_until
                    && now < lease_until - send
            });
        Ok(claimed.then(|| Box::new(held) as DeliveryHold))
    }

    async fn delete_addressed_to(
        &self,
        account_id: Uuid,
        address: &str,
        until: Timestamp,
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

    async fn delete_settled(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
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

    async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError> {
        let pending: Vec<Timestamp> = self
            .notifications
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|stored| stored.status() == NotificationStatus::Pending)
            .map(Notification::created_at)
            .collect();
        let first = pending.iter().min();
        Ok(Backlog {
            pending: pending.len() as u64,
            longest_wait: first
                .map_or(TimeDelta::zero(), |first| now - *first)
                .max(TimeDelta::zero()),
        })
    }

    async fn latest(&self, which: &WhichEmails, limit: u32) -> Result<Vec<EmailRecord>, AppError> {
        let is_one = |stored: &&Notification| {
            let Message::Email(email) = stored.message();
            match which {
                WhichEmails::WithId(id) => stored.id() == *id,
                WhichEmails::To(address) => {
                    email.to().as_str().to_lowercase() == address.as_str().to_lowercase()
                }
                WhichEmails::Failing => stored.last_error().is_some(),
            }
        };
        let mut found: Vec<Notification> = {
            let notifications = self
                .notifications
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            notifications.iter().filter(is_one).cloned().collect()
        };
        found.sort_by_key(|stored| Reverse((stored.created_at(), stored.id())));
        found.truncate(limit as usize);
        Ok(found.iter().map(record).collect())
    }
}

fn record(stored: &Notification) -> EmailRecord {
    let Message::Email(email) = stored.message();
    EmailRecord {
        id: stored.id(),
        account_id: stored.account_id(),
        status: stored.status(),
        attempts: stored.attempts(),
        to: Ok(email.to().as_str().to_owned()),
        subject: Ok(email.subject().as_str().to_owned()),
        last_error: stored.last_error().map(|error| Ok(error.to_owned())),
        created_at: stored.created_at(),
        next_attempt_at: stored.next_attempt_at(),
        sent_at: stored.sent_at(),
    }
}
