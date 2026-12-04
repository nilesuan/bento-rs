//! Notifications use cases, one file each.
//!
//! Other modules queue messages through the public contract
//! ([`NotifierService`]); `server` runs [`DeliverDueNotifications`] on a timer.

mod deliver_due;
mod notifier;
mod queue_email;

use std::sync::Arc;

use kernel::Clock;
use notifications_domain::{EmailSender, NotificationRepository};

pub use deliver_due::{DeliverDueNotifications, DeliveryReport};
pub use notifier::NotifierService;
pub use queue_email::{QueueEmail, QueueEmailInput};

/// Every notifications use case.
#[derive(Clone)]
pub struct NotificationsUseCases {
    pub queue_email: QueueEmail,
    pub deliver_due: DeliverDueNotifications,
}

impl NotificationsUseCases {
    pub fn new(
        notifications: Arc<dyn NotificationRepository>,
        email: Arc<dyn EmailSender>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            queue_email: QueueEmail::new(notifications.clone(), clock.clone()),
            deliver_due: DeliverDueNotifications::new(notifications, email, clock),
        }
    }
}
