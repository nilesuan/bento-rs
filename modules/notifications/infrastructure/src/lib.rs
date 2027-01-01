//! Adapters for the notifications domain's ports.
//!
//! - Outboxes: [`PgNotificationRepository`] and [`InMemoryNotificationRepository`].
//! - Email senders: [`SmtpEmailSender`] for real mail through any SMTP
//!   server (Mailpit locally, or a provider's relay), [`SesEmailSender`]
//!   for Amazon SES's API, [`ApiEmailSender`] for another provider's HTTP
//!   API (Mailgun, Mailchimp Transactional, SendGrid, Postmark, Resend),
//!   [`LogEmailSender`] for development without a mail server,
//!   [`RefusingEmailSender`] for a process that sends none, and
//!   [`InMemoryMailbox`] for tests.

mod api;
mod mailbox;
mod memory;
mod postgres;
mod senders;
mod ses;

pub use api::{ApiEmailSender, EmailApi, EmailApiSettings};
pub use mailbox::InMemoryMailbox;
pub use memory::InMemoryNotificationRepository;
pub use postgres::{ENCRYPTED, PgNotificationRepository};
pub use senders::{LogEmailSender, MailSetupError, RefusingEmailSender, SmtpEmailSender};
pub use ses::{SesEmailSender, SesSettings};

use platform::tenants::Table;
use sqlx::migrate::Migrator;

/// The notifications module's migrations (`migrations/`, embedded at
/// compile time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Whose rows the module's tables hold (ADR 0220).
pub const TABLES: &[Table] = &[
    Table::of_the_deployment(
        "notifications.notifications",
        "the server sends what is due, whoever it is about, and no tenant reads it here",
    ),
    Table::of_the_deployment("notifications.changes", "they are of the module's key"),
    Table::of_the_deployment("notifications.data_keys", "one key encrypts every email"),
];
