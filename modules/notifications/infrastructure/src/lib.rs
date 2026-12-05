//! Adapters for the notifications domain's ports.
//!
//! - Outboxes: [`PgNotificationRepository`] and [`InMemoryNotificationRepository`].
//! - Email senders: [`SmtpEmailSender`] for real mail through any SMTP
//!   server (Mailpit locally, or a provider's relay), [`ApiEmailSender`] for
//!   a provider's HTTP API (Mailgun, Mailchimp Transactional, SendGrid,
//!   Postmark, Resend), [`LogEmailSender`] for development without a mail
//!   server, and [`InMemoryMailbox`] for tests.

mod api;
mod mailbox;
mod memory;
mod postgres;
mod senders;

pub use api::{ApiEmailSender, EmailApi, EmailApiSettings};
pub use mailbox::InMemoryMailbox;
pub use memory::InMemoryNotificationRepository;
pub use postgres::PgNotificationRepository;
pub use senders::{LogEmailSender, MailSetupError, SmtpEmailSender};

use sqlx::migrate::Migrator;

/// The notifications module's migrations (`migrations/`, embedded at
/// compile time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
