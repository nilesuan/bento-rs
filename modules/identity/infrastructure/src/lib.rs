//! Adapters for the identity domain's ports.
//!
//! - Passwords: [`Argon2PasswordHasher`]. Access tokens: [`JwtAccessTokens`].
//! - An identity provider's tokens: [`OidcTokens`] (OpenID Connect).
//! - What apps say of themselves: [`HttpAppDocuments`], over HTTPS, or
//!   [`InMemoryAppDocuments`].
//! - Stores: `Pg*Repository` (Postgres) and `InMemory*Repository`; service
//!   accounts and their client secrets in one store,
//!   [`PgServiceAccountStore`] or [`InMemoryServiceAccountStore`].
//! - Revoked access tokens: [`RedisRevokedTokens`] or, without a cache
//!   server, [`PgRevokedTokens`], each shared by every instance, or
//!   [`InMemoryRevokedTokens`].
//! - The counts of attempts that the account flows and the token endpoint
//!   are limited by: [`RedisAttemptLimiter`] or [`PgAttemptLimiter`], each
//!   shared by every instance, or [`InMemoryAttemptLimiter`].
//!   [`RememberingAttemptLimiter`] asks one of them no more about a key that
//!   it refused.
//! - Emails: [`EmailIdentityMailer`] writes them and posts them to the
//!   `EmailOutbox` port.
//!
//! The ports that other modules answer (`UserAccounts`, `EmailOutbox`,
//! `PrincipalGrants`) are implemented in `framework`, which bridges modules:
//! this crate depends on no other module.

mod app_documents;
mod attempts;
mod brief_writes;
mod connected_apps;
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

pub use app_documents::{HttpAppDocuments, InMemoryAppDocuments};
pub use attempts::{
    AttemptThen, InMemoryAttemptLimiter, PgAttemptLimiter, RedisAttemptLimiter,
    RememberingAttemptLimiter,
};
pub use connected_apps::{InMemoryConnectedAppRepository, PgConnectedAppRepository};
pub use jwt::{AccessTokenSetupError, JwtAccessTokens};
pub use mailer::EmailIdentityMailer;
pub use memory::{
    InMemoryCredentialRepository, InMemoryExternalIdentityRepository,
    InMemoryOneTimeTokenRepository, InMemoryRefreshTokenRepository,
};
pub use oidc::{OidcSettings, OidcSetupError, OidcTokens};
pub use passwords::Argon2PasswordHasher;
pub use postgres::{
    ENCRYPTED, PgCredentialRepository, PgExternalIdentityRepository, PgOneTimeTokenRepository,
    PgRefreshTokenRepository, SIGNED,
};
pub use revoked_tokens::{InMemoryRevokedTokens, PgRevokedTokens, RedisRevokedTokens};
pub use service_accounts::{InMemoryServiceAccountStore, PgServiceAccountStore};

use sqlx::migrate::Migrator;

/// The identity module's migrations (`migrations/`, embedded at compile
/// time). Schema and history table come from `sqlx.toml`.
pub static MIGRATOR: Migrator = sqlx::migrate!("./migrations");
