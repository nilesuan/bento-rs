//! Notifications use cases, one file each.
//!
//! Other modules queue messages through the public contract
//! ([`NotifierService`]); `server` runs [`DeliverDueNotifications`] and
//! [`DeleteOldNotifications`] on timers. [`EraseRecipient`] erases a
//! deleted user's emails.

mod delete_old;
mod deliver_due;
mod erase_recipient;
mod notifier;
mod queue_email;

use std::sync::Arc;

use chrono::TimeDelta;
use kernel::{Clock, UserEraser};
use notifications_domain::{EmailSender, NotificationRepository};

pub use delete_old::DeleteOldNotifications;
pub use deliver_due::{DeliverDueNotifications, DeliveryReport};
pub use erase_recipient::EraseRecipient;
pub use notifier::NotifierService;
pub use queue_email::{QueueEmail, QueueEmailInput};

/// Every notifications use case.
#[derive(Clone)]
pub struct NotificationsUseCases {
    pub queue_email: QueueEmail,
    pub deliver_due: DeliverDueNotifications,
    erase_recipient: EraseRecipient,
    pub delete_old: DeleteOldNotifications,
}

impl NotificationsUseCases {
    /// `retention` is how long a notification is kept once it was sent or
    /// given up on.
    pub fn new(
        notifications: Arc<dyn NotificationRepository>,
        email: Arc<dyn EmailSender>,
        clock: Arc<dyn Clock>,
        retention: TimeDelta,
    ) -> Self {
        Self {
            queue_email: QueueEmail::new(notifications.clone(), clock.clone()),
            deliver_due: DeliverDueNotifications::new(notifications.clone(), email, clock.clone()),
            erase_recipient: EraseRecipient::new(notifications.clone()),
            delete_old: DeleteOldNotifications::new(notifications, clock, retention),
        }
    }

    /// What erases a deleted user's data in the module: `server` gives it
    /// to the users module (ADR 0042).
    pub fn user_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(self.erase_recipient.clone())
    }
}
