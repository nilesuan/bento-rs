//! Notifications use cases, one file each.
//!
//! Other modules queue messages through the public contract
//! ([`NotifierService`]), and a job sends each one ([`SendEmail`]).
//! `framework` runs [`RequeueOverdueEmails`] and [`DeleteOldNotifications`] on
//! timers, and exports what [`MeasureOutbox`] says as metrics.
//! [`EraseRecipient`] erases a deleted user's emails, and [`ListEmails`] shows
//! an operator what became of some.

mod delete_old;
mod erase_recipient;
mod list_emails;
mod measure_outbox;
mod notifier;
mod queue_email;
mod requeue_overdue;
mod send_email;

use std::sync::Arc;

use kernel::{Clock, JobHandler, JobKind, Jobs, TimeDelta, UserEraser};
use notifications_domain::{EmailSender, NotificationRepository, jobs::SEND_EMAIL};

pub use delete_old::DeleteOldNotifications;
pub use erase_recipient::EraseRecipient;
pub use list_emails::ListEmails;
pub use measure_outbox::MeasureOutbox;
pub use notifier::NotifierService;
pub use queue_email::{QueueEmail, QueueEmailInput};
pub use requeue_overdue::RequeueOverdueEmails;
pub use send_email::SendEmail;

/// Every notifications use case.
#[derive(Clone)]
pub struct NotificationsUseCases {
    pub queue_email: QueueEmail,
    send_email: SendEmail,
    pub requeue_overdue: RequeueOverdueEmails,
    pub measure_outbox: MeasureOutbox,
    pub list_emails: ListEmails,
    erase_recipient: EraseRecipient,
    pub delete_old: DeleteOldNotifications,
}

impl NotificationsUseCases {
    /// `retention` is how long a notification is kept once it was sent or
    /// given up on.
    pub fn new(
        notifications: Arc<dyn NotificationRepository>,
        email: Arc<dyn EmailSender>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
        retention: TimeDelta,
    ) -> Self {
        Self {
            queue_email: QueueEmail::new(notifications.clone(), jobs.clone(), clock.clone()),
            send_email: SendEmail::new(notifications.clone(), email, clock.clone()),
            requeue_overdue: RequeueOverdueEmails::new(notifications.clone(), jobs, clock.clone()),
            measure_outbox: MeasureOutbox::new(notifications.clone(), clock.clone()),
            list_emails: ListEmails::new(notifications.clone()),
            erase_recipient: EraseRecipient::new(notifications.clone()),
            delete_old: DeleteOldNotifications::new(notifications, clock, retention),
        }
    }

    /// What runs each kind of the module's jobs. `framework` gives them to the
    /// worker.
    pub fn job_handlers(&self) -> Vec<(JobKind, Arc<dyn JobHandler>)> {
        vec![(SEND_EMAIL, Arc::new(self.send_email.clone()))]
    }

    /// What erases a deleted user's data in the module: `framework` gives it
    /// to the users module (ADR 0042).
    pub fn user_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(self.erase_recipient.clone())
    }
}
