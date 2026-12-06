use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;
use uuid::Uuid;

use crate::{DeliveryError, Email, Notification, NotificationId};

/// The outbox: where notifications wait for delivery. Implemented in
/// `notifications-infrastructure` (Postgres and in-memory); every
/// implementation must behave the same.
#[async_trait]
pub trait NotificationRepository: Send + Sync {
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

    /// Admit a pending, unexpired claim. Hold the returned guard through
    /// the send; deletion of this notification waits for the guard to drop.
    async fn admit_delivery(
        &self,
        id: NotificationId,
        lease_until: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<Box<dyn Send>>, AppError>;

    /// Deletes the emails of a user being erased, whatever their status,
    /// claimed ones included: those about the account `account_id`, to
    /// whatever address and whenever they were made, and those to
    /// `address`, in any letter case, that are about no account and were
    /// made at `until` or before. Another account's are kept, even with the
    /// same address: someone who signed up again with it keeps theirs. A
    /// worker that claimed one of them before checks it right before it
    /// sends it ([`admit_delivery`](Self::admit_delivery)), so none begins to
    /// be sent once this has returned. Returns how many there were.
    async fn delete_addressed_to(
        &self,
        account_id: Uuid,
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
