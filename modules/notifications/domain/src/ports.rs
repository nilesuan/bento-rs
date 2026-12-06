use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;

use crate::{DeliveryError, Email, Notification};

/// The outbox: where notifications wait for delivery. Implemented in
/// `notifications-infrastructure` (Postgres and in-memory); every
/// implementation must behave the same.
#[async_trait]
pub trait NotificationRepository: Send + Sync {
    /// Recheck the claim before sending. Erasure waits until the send guard drops.
    async fn admit_delivery(&self, n: &Notification) -> Result<Option<Box<dyn Send>>, AppError>;

    async fn insert(&self, notification: &Notification) -> Result<(), AppError>;

    /// Takes up to `limit` notifications that are due at `now`, oldest
    /// first, and leases each until `lease_until` (see
    /// [`Notification::lease`]). Two workers never get the same one.
    async fn claim_due(
        &self,
        now: DateTime<Utc>,
        lease_until: DateTime<Utc>,
        limit: u32,
    ) -> Result<Vec<Notification>, AppError>;

    /// Saves an outcome only while the original lease is still held.
    async fn update(
        &self,
        notification: &Notification,
        lease_until: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, AppError>;

    /// Delete the account's emails, including leased ones. For untagged
    /// legacy mail, match the address and cutoff. Active sends finish first.
    async fn delete_addressed_to(
        &self,
        account_id: uuid::Uuid,
        address: &str,
        until: DateTime<Utc>,
    ) -> Result<u64, AppError>;
}

/// Hands emails to a mail server. Implemented in
/// `notifications-infrastructure`: SMTP, a log for development, and an
/// in-memory mailbox for tests.
#[async_trait]
pub trait EmailSender: Send + Sync {
    /// Stop the send attempt by the absolute batch deadline.
    async fn send(&self, email: &Email, deadline: std::time::Instant) -> Result<(), DeliveryError>;
}
