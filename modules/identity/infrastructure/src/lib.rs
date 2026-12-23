//! Adapters for the identity domain's ports.
//!
//! - Passwords: [`Argon2PasswordHasher`]. Access tokens: [`JwtAccessTokens`].
//! - An identity provider's tokens: [`OidcTokens`] (OpenID Connect).
//! - Stores: `Pg*Repository` (Postgres) and `InMemory*Repository`; service
//!   accounts and their client secrets in one store,
//!   [`PgServiceAccountStore`] or [`InMemoryServiceAccountStore`].
//! - Revoked access tokens: [`RedisRevokedTokens`], shared by every
//!   instance, or [`InMemoryRevokedTokens`].
//! - The counts of attempts that the account flows and the token endpoint
//!   are limited by: [`RedisAttemptLimiter`], shared by every instance, or
//!   [`InMemoryAttemptLimiter`]. [`RememberingAttemptLimiter`] asks one of
//!   them no more about a key that it refused.
//! - Emails: [`EmailIdentityMailer`] writes them and posts them to the
//!   `EmailOutbox` port.
//!
//! The ports that other modules answer (`UserAccounts`, `EmailOutbox`,
//! `PrincipalGrants`) are implemented in `server`, which bridges modules:
//! this crate depends on no other module.

mod attempts;
mod jwt;
mod mailer;
mod memory;
mod oidc;
mod passwords;
mod postgres;
mod revoked_tokens;
mod service_accounts;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use attempts::{InMemoryAttemptLimiter, RedisAttemptLimiter, RememberingAttemptLimiter};
pub use jwt::{AccessTokenSetupError, JwtAccessTokens};
pub use mailer::EmailIdentityMailer;
pub use memory::{
    InMemoryCredentialRepository, InMemoryExternalIdentityRepository,
    InMemoryOneTimeTokenRepository, InMemoryRefreshTokenRepository,
};
pub use oidc::{OidcSettings, OidcSetupError, OidcTokens};
pub use passwords::Argon2PasswordHasher;
pub use postgres::{
    PgCredentialRepository, PgExternalIdentityRepository, PgOneTimeTokenRepository,
    PgRefreshTokenRepository,
};
pub use revoked_tokens::{InMemoryRevokedTokens, RedisRevokedTokens};
pub use service_accounts::{InMemoryServiceAccountStore, PgServiceAccountStore};

use kernel::AppError;
use platform::telemetry::in_current_reports;
use sqlx::migrate::Migrator;
use tracing::Instrument as _;

/// The identity module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");

/// Runs `asking`, which asks a server and does what follows from its answer,
/// in a task of its own: to its end, even when whoever waits for it leaves,
/// as a request does once its caller hangs up. What it logs goes where their
/// own does, their error reports included.
async fn to_its_end<T: Send + 'static>(
    asking: impl Future<Output = Result<T, AppError>> + Send + 'static,
) -> Result<T, AppError> {
    let asking = in_current_reports(asking).in_current_span();
    tokio::spawn(asking).await.map_err(AppError::internal)?
}
