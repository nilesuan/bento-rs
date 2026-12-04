//! Adapters for the identity domain's ports.
//!
//! - Passwords: [`Argon2PasswordHasher`]. Access tokens: [`JwtAccessTokens`].
//! - Stores: `Pg*Repository` (Postgres) and `InMemory*Repository`.
//! - Emails: [`EmailIdentityMailer`] writes them and posts them to the
//!   `EmailOutbox` port.
//!
//! The ports that other modules answer (`UserAccounts`, `EmailOutbox`) are
//! implemented in `server`, which bridges modules: this crate depends on no
//! other module.

mod jwt;
mod mailer;
mod memory;
mod passwords;
mod postgres;

pub use jwt::{AccessTokenSetupError, JwtAccessTokens};
pub use mailer::EmailIdentityMailer;
pub use memory::{
    InMemoryCredentialRepository, InMemoryOneTimeTokenRepository, InMemoryRefreshTokenRepository,
};
pub use passwords::Argon2PasswordHasher;
pub use postgres::{PgCredentialRepository, PgOneTimeTokenRepository, PgRefreshTokenRepository};

use sqlx::migrate::Migrator;

/// The identity module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
