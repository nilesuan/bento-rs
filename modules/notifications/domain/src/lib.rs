//! Notifications domain: what a notification is, and the rules for
//! delivering it and retrying when delivery fails.
//!
//! Email is the only channel so far. A new channel (SMS, push) is a new
//! [`Message`] variant and a sender port for it, implemented in
//! `notifications-infrastructure`.

mod email;
mod error;
mod notification;
mod ports;

pub use email::{Email, EmailAddress, Subject};
pub use error::NotificationError;
pub use notification::{DeliveryError, Message, Notification, NotificationId, NotificationStatus};
pub use ports::{DeliveryHold, EmailSender, NotificationRepository};
