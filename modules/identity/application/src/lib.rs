//! Identity use cases, one file each.
//!
//! [`Authenticate`] turns a request's access token into the
//! [`kernel::Actor`] every other use case checks; `server` calls it for each
//! request. The rest are the account flows behind `/api/v1/auth/...`
//! ([`AccountUseCases`]).
//!
//! Who keeps the accounts is chosen once, by `server`: this server, with
//! passwords and its own access tokens ([`IdentityUseCases::new`]), or an
//! identity provider such as Auth0 or Firebase, whose tokens it checks
//! ([`IdentityUseCases::with_provider`]). Then the account flows are the
//! provider's, and here they answer `identity.provider_managed`.

mod authenticate;
mod links;
mod password_reset;
mod provider;
mod refresh_session;
mod sessions;
mod sign_in;
mod sign_out;
mod sign_up;
mod verify_email;

use std::sync::Arc;

use identity_domain::{
    AccessTokens, CredentialRepository, ExternalIdentityRepository, ExternalTokens, IdentityError,
    IdentityMailer, OneTimeTokenRepository, PasswordHasher, RefreshTokenRepository, UserAccounts,
};
use kernel::{AppError, Clock};

pub use authenticate::Authenticate;
pub use password_reset::{RequestPasswordReset, ResetPassword, ResetPasswordInput};
pub use refresh_session::RefreshSession;
pub use sessions::{Session, SessionSettings};
pub use sign_in::{SignIn, SignInInput};
pub use sign_out::SignOut;
pub use sign_up::{SignUp, SignUpInput};
pub use verify_email::{ResendEmailVerification, VerifyEmail};

/// Every port the identity use cases need when this server keeps the
/// accounts, chosen by `server`.
#[derive(Clone)]
pub struct IdentityPorts {
    pub credentials: Arc<dyn CredentialRepository>,
    pub refresh_tokens: Arc<dyn RefreshTokenRepository>,
    pub one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    pub passwords: Arc<dyn PasswordHasher>,
    pub access_tokens: Arc<dyn AccessTokens>,
    pub accounts: Arc<dyn UserAccounts>,
    pub mailer: Arc<dyn IdentityMailer>,
    pub clock: Arc<dyn Clock>,
}

/// Every port the identity use cases need when an identity provider keeps
/// the accounts, chosen by `server`.
#[derive(Clone)]
pub struct ProviderPorts {
    /// Checks the provider's tokens.
    pub tokens: Arc<dyn ExternalTokens>,
    /// Which account each of the provider's users has here.
    pub identities: Arc<dyn ExternalIdentityRepository>,
    pub accounts: Arc<dyn UserAccounts>,
    pub clock: Arc<dyn Clock>,
}

/// The identity use cases, cloned into each transport (REST, GraphQL) and
/// into the server's authentication middleware.
#[derive(Clone)]
pub struct IdentityUseCases {
    pub authenticate: Authenticate,
    /// `None` when an identity provider keeps the accounts.
    accounts: Option<AccountUseCases>,
}

impl IdentityUseCases {
    /// This server keeps the accounts: people sign up and in with a
    /// password, and it signs their access tokens.
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            authenticate: Authenticate::new(ports),
            accounts: Some(AccountUseCases::new(ports, settings)),
        }
    }

    /// An identity provider keeps the accounts: it signs people up and in,
    /// and callers send its tokens. Each of its users gets an account here
    /// the first time they call. The account flows answer
    /// `identity.provider_managed`.
    pub fn with_provider(ports: &ProviderPorts) -> Self {
        Self {
            authenticate: Authenticate::with_provider(ports),
            accounts: None,
        }
    }

    /// The account flows, or `identity.provider_managed` (404) when an
    /// identity provider keeps the accounts.
    pub fn accounts(&self) -> Result<&AccountUseCases, AppError> {
        self.accounts
            .as_ref()
            .ok_or_else(|| IdentityError::ProviderManaged.into())
    }
}

/// Signing up and in, sessions and email links: what this server does when
/// it keeps the accounts.
#[derive(Clone)]
pub struct AccountUseCases {
    pub sign_up: SignUp,
    pub sign_in: SignIn,
    pub refresh_session: RefreshSession,
    pub sign_out: SignOut,
    pub verify_email: VerifyEmail,
    pub resend_email_verification: ResendEmailVerification,
    pub request_password_reset: RequestPasswordReset,
    pub reset_password: ResetPassword,
}

impl AccountUseCases {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            sign_up: SignUp::new(ports, settings),
            sign_in: SignIn::new(ports, settings),
            refresh_session: RefreshSession::new(ports, settings),
            sign_out: SignOut::new(ports),
            verify_email: VerifyEmail::new(ports),
            resend_email_verification: ResendEmailVerification::new(ports),
            request_password_reset: RequestPasswordReset::new(ports),
            reset_password: ResetPassword::new(ports),
        }
    }
}

/// Test doubles and a harness shared by the use-case tests.
#[cfg(test)]
mod testing;
