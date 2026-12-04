//! Adapters for the identity domain's ports.
//!
//! - Passwords: [`Argon2PasswordHasher`]. Access tokens: [`JwtAccessTokens`].
//! - Stores: `Pg*Repository` (Postgres) and `InMemory*Repository`.
//! - Other modules, through their contracts: [`UsersAccounts`] (users),
//!   [`AccessGrantedPermissions`] (access) and
//!   [`NotificationsIdentityMailer`] (notifications), which writes the
//!   emails.

mod access;
mod jwt;
mod mailer;
mod memory;
mod passwords;
mod postgres;
mod users;

pub use access::AccessGrantedPermissions;
pub use jwt::{AccessTokenSetupError, JwtAccessTokens};
pub use mailer::NotificationsIdentityMailer;
pub use memory::{
    InMemoryCredentialRepository, InMemoryOneTimeTokenRepository, InMemoryRefreshTokenRepository,
};
pub use passwords::Argon2PasswordHasher;
pub use postgres::{PgCredentialRepository, PgOneTimeTokenRepository, PgRefreshTokenRepository};
pub use users::UsersAccounts;

use sqlx::migrate::Migrator;

/// The identity module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
