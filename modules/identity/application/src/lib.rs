//! Identity use cases, one file each.
//!
//! [`Authenticate`] turns a request's access token into the
//! [`kernel::Actor`] every other use case checks; `server` calls it for each
//! request. The rest are the account flows behind `/api/v1/auth/...`.

mod authenticate;
mod links;
mod password_reset;
mod refresh_session;
mod sessions;
mod sign_in;
mod sign_out;
mod sign_up;
mod verify_email;

use std::sync::Arc;

use identity_domain::{
    AccessTokens, CredentialRepository, GrantedPermissions, IdentityMailer, OneTimeTokenRepository,
    PasswordHasher, RefreshTokenRepository, UserAccounts,
};
use kernel::Clock;

pub use authenticate::Authenticate;
pub use password_reset::{RequestPasswordReset, ResetPassword, ResetPasswordInput};
pub use refresh_session::RefreshSession;
pub use sessions::{Session, SessionSettings};
pub use sign_in::{SignIn, SignInInput};
pub use sign_out::SignOut;
pub use sign_up::{SignUp, SignUpInput};
pub use verify_email::{ResendEmailVerification, VerifyEmail};

/// Every port the identity use cases need, chosen by `server`.
#[derive(Clone)]
pub struct IdentityPorts {
    pub credentials: Arc<dyn CredentialRepository>,
    pub refresh_tokens: Arc<dyn RefreshTokenRepository>,
    pub one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    pub passwords: Arc<dyn PasswordHasher>,
    pub access_tokens: Arc<dyn AccessTokens>,
    pub accounts: Arc<dyn UserAccounts>,
    pub permissions: Arc<dyn GrantedPermissions>,
    pub mailer: Arc<dyn IdentityMailer>,
    pub clock: Arc<dyn Clock>,
}

/// Every identity use case, cloned into each transport (REST, GraphQL) and
/// into the server's authentication middleware.
#[derive(Clone)]
pub struct IdentityUseCases {
    pub sign_up: SignUp,
    pub sign_in: SignIn,
    pub refresh_session: RefreshSession,
    pub sign_out: SignOut,
    pub verify_email: VerifyEmail,
    pub resend_email_verification: ResendEmailVerification,
    pub request_password_reset: RequestPasswordReset,
    pub reset_password: ResetPassword,
    pub authenticate: Authenticate,
}

impl IdentityUseCases {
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
            authenticate: Authenticate::new(ports),
        }
    }
}

/// Test doubles and a harness shared by the use-case tests.
#[cfg(test)]
mod testing;
