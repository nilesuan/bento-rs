//! Notifications domain: what a notification is, and the rules for
//! delivering it and giving it up when delivery fails.
//!
//! Email is the only channel so far. A new channel (SMS, push) is a new
//! [`Message`] variant and a sender port for it, implemented in
//! `notifications-infrastructure`.

mod email;
mod error;
pub mod jobs;
mod notification;
mod ports;

pub use email::{Email, EmailAddress, Subject};
pub use error::NotificationError;
pub use notification::{
    DeliveryError, DeliveryErrorKind, Message, Notification, NotificationId, NotificationStatus,
    SenderRefusal,
};
pub use ports::{
    Backlog, Claim, DeliveryHold, EmailRecord, EmailSender, NotificationRepository, Shown,
    WhichEmails,
};
