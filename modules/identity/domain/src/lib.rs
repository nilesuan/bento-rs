//! Identity domain (authentication): proving who you are.
//!
//! Users belong to the users module; this module holds what they sign in
//! with. A [`Credential`] keeps a user's password as an Argon2id hash and
//! whether they have confirmed their email address. Signing in starts a
//! session: a short-lived access token, which requests carry, and a
//! [`RefreshToken`], which buys new tokens and works only once. Links in
//! emails carry [`OneTimeToken`]s. Tokens are stored as SHA-256 hashes, so
//! the database holds no secret that works.

mod credential;
mod error;
mod one_time;
mod password;
mod ports;
mod session;
mod token;

pub use credential::Credential;
pub use error::IdentityError;
pub use one_time::{OneTimeToken, TokenPurpose};
pub use password::{Password, PasswordHash};
pub use ports::{
    AccessClaims, AccessTokens, Account, CredentialRepository, EmailOutbox, IdentityMailer,
    OneTimeTokenRepository, OutgoingEmail, PasswordHasher, RefreshTokenRepository, UserAccounts,
};
pub use session::{RefreshToken, RefreshTokenState, SessionId};
pub use token::{SecretToken, TokenHash};
