use async_trait::async_trait;
use kernel::{AppError, Timestamp};
use uuid::Uuid;

use crate::{DeliveryError, Email, Notification, NotificationId};

/// What a worker holds while it sends a notification that it claimed:
/// until it is dropped, a deletion of the notification waits. See
/// [`NotificationRepository::hold_claimed`].
pub type DeliveryHold = Box<dyn Send>;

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
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
    ) -> Result<Vec<Notification>, AppError>;

    /// Saves a try's count or its outcome, or a notification given back,
    /// only while the original lease is still held.
    async fn update(
        &self,
        notification: &Notification,
        lease_until: Timestamp,
        now: Timestamp,
    ) -> Result<bool, AppError>;

    /// Holds the notification for its send, if it may be sent now: it is
    /// still in the outbox, pending, and the claim that leased it until
    /// `lease_until` still holds at `now`. `None` if not. The hold is the
    /// notification's lock, which a write takes too: taking it waits for a
    /// [`delete_addressed_to`](Self::delete_addressed_to) that is deleting
    /// the notification, and then finds it gone, and a deletion of it that
    /// comes while it is held waits until it is dropped. A worker takes it
    /// right before each send and drops it once the send has ended, so
    /// that once a deletion has returned, no send of what it deleted is
    /// under way or starts. A deletion of other notifications does not
    /// wait for it.
    async fn hold_claimed(
        &self,
        id: NotificationId,
        lease_until: Timestamp,
        now: Timestamp,
    ) -> Result<Option<DeliveryHold>, AppError>;

    /// Deletes the emails of a user being erased, whatever their status,
    /// claimed ones included: those about the account `account_id`, to
    /// whatever address and whenever they were made, and those to
    /// `address`, in any letter case, that are about no account and were
    /// made at `until` or before. Another account's are kept, even with the
    /// same address: someone who signed up again with it keeps theirs. It
    /// waits for a worker that holds one of them for its send
    /// ([`hold_claimed`](Self::hold_claimed)), so that once this has
    /// returned, no send of what it deleted is under way or starts.
    /// Returns how many there were.
    async fn delete_addressed_to(
        &self,
        account_id: Uuid,
        address: &str,
        until: Timestamp,
    ) -> Result<u64, AppError>;

    /// Deletes up to `limit` notifications that were sent or given up on
    /// before `before` (see [`Notification::settled_by`]), those settled
    /// first first, and returns how many it deleted. Never a pending one.
    /// Callers that run at once delete different notifications, and none
    /// waits for one another holds.
    async fn delete_settled(&self, before: Timestamp, limit: u32) -> Result<u64, AppError>;
}

/// Hands emails to a mail server. Implemented in
/// `notifications-infrastructure`: SMTP, a log for development, and an
/// in-memory mailbox for tests.
#[async_trait]
pub trait EmailSender: Send + Sync {
    /// Stop the send attempt by the absolute batch deadline.
    async fn send(&self, email: &Email, deadline: std::time::Instant) -> Result<(), DeliveryError>;
}
