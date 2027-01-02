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
//! And a user may let an app, such as an AI assistant, call part of the API
//! for them: a [`ConnectedApp`]. It is known by the address of a document
//! about it ([`AppAddress`]), asks on a page where the user signs in, and
//! gets a code there, which it exchanges for tokens. Its session is one of
//! the user's own, so it ends with them.
//!
//! What costs the service something real, a password checked, an email
//! sent, a secret looked up, is limited: an [`AttemptLimiter`] counts the
//! attempts from each address and at each account.

mod app_address;
mod app_document;
mod attempts;
pub mod authorization;
mod connected_app;
mod credential;
mod error;
mod external;
pub mod features;
mod guessable;
pub mod jobs;
mod judged_part;
mod known_words;
mod late_listing;
mod one_time;
mod password;
mod ports;
mod public_address;
mod required_claim;
mod resource;
mod return_address;
mod service_account;
mod session;
mod token;
mod web_address;

pub use app_address::{AllowedApps, AllowedAppsError, AppAddress};
pub use app_document::{AppDocument, AppDocumentFields, AppName};
pub use attempts::{
    Attempt, AttemptFlow, AttemptKey, AttemptKeys, AttemptLimit, AttemptLimiter, Limit,
};
pub use connected_app::{CodeChallenge, ConnectedApp, Connection, StoredConnectedApp};
pub use credential::Credential;
pub use error::IdentityError;
pub use external::{ExternalClaims, ExternalIdentity};
pub use guessable::Weakness;
pub use known_words::KnownWords;
pub use late_listing::late_listing_ms;
pub use one_time::{OneTimeToken, TokenPurpose};
pub use password::{NewPassword, Password, PasswordHash};
pub use ports::{
    AccessClaims, AccessTokens, Account, AppDocuments, ChangeLog, ClientSecretRepository,
    ConnectedAppRepository, CredentialRepository, EmailOutbox, Exchange,
    ExternalIdentityRepository, ExternalTokens, IdentityMailer, OneTimeTokenRepository,
    OutgoingEmail, PasswordChange, PasswordHasher, PrincipalGrants, RefreshTokenRepository,
    Revocation, RevokedTokens, ServiceAccountRepository, Subject, UserAccounts,
};
pub use public_address::is_public;
pub use required_claim::{RequiredClaim, UnmetClaim};
pub use resource::Resources;
pub use return_address::ReturnAddress;
pub use service_account::{ClientSecret, ServiceAccount};
pub use session::{OtherSessions, RefreshToken, RefreshTokenState, SessionId};
pub use token::{AppTokenKind, SecretToken, TokenHash};
