//! Identity domain (authentication): proving who you are.
//!
//! Users belong to the users module; this module holds what they sign in
//! with. A [`Credential`] keeps a user's password as an Argon2id hash and
//! whether they have confirmed their email address. Signing in starts a
//! session: a short-lived access token, which requests carry, and a
//! [`RefreshToken`], which buys new tokens and works only once. Links in
//! emails carry [`OneTimeToken`]s. Tokens are stored as SHA-256 hashes, so
//! the database holds no secret that works.
//!
//! Or an identity provider keeps the accounts instead (`external`): it signs
//! users in, the server checks its tokens ([`ExternalTokens`]), and each of
//! its users gets an account here the first time they call, linked to their
//! [`ExternalIdentity`].
//!
//! Programs call the API too: a [`ServiceAccount`] exchanges one of its
//! [`ClientSecret`]s for a short-lived access token, and may rotate its own
//! secrets.
//!
//! What costs the service something real, a password checked, an email
//! sent, a secret looked up, is limited: an [`AttemptLimiter`] counts the
//! attempts from each address and at each account.

mod attempts;
pub mod authorization;
mod credential;
mod error;
mod external;
pub mod jobs;
mod late_listing;
mod one_time;
mod password;
mod ports;
mod service_account;
mod session;
mod token;

pub use attempts::{
    Attempt, AttemptFlow, AttemptKey, AttemptKeys, AttemptLimit, AttemptLimiter, Limit,
};
pub use credential::Credential;
pub use error::IdentityError;
pub use external::{ExternalClaims, ExternalIdentity};
pub use late_listing::late_listing_ms;
pub use one_time::{OneTimeToken, TokenPurpose};
pub use password::{Password, PasswordHash};
pub use ports::{
    AccessClaims, AccessTokens, Account, ChangeLog, ClientSecretRepository, CredentialRepository,
    EmailOutbox, ExternalIdentityRepository, ExternalTokens, IdentityMailer,
    OneTimeTokenRepository, OutgoingEmail, PasswordHasher, PrincipalGrants, RefreshTokenRepository,
    Revocation, RevokedTokens, ServiceAccountRepository, Subject, UserAccounts,
};
pub use service_account::{ClientSecret, ServiceAccount};
pub use session::{OtherSessions, RefreshToken, RefreshTokenState, SessionId};
pub use token::{SecretToken, TokenHash};
