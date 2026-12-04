use async_trait::async_trait;
use chrono::{DateTime, Utc};
use kernel::AppError;

use crate::{DeliveryError, Email, Notification};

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

    /// Saves the outcome of a delivery attempt.
    async fn update(&self, notification: &Notification) -> Result<(), AppError>;
}

/// Hands emails to a mail server. Implemented in
/// `notifications-infrastructure`: SMTP, a log for development, and an
/// in-memory mailbox for tests.
#[async_trait]
pub trait EmailSender: Send + Sync {
    async fn send(&self, email: &Email) -> Result<(), DeliveryError>;
}
