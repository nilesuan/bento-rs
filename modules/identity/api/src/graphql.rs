use async_graphql::{Context, Object, Result};
use identity_application::{AccountUseCases, IdentityUseCases};
use web::{Costly, graphql_actor, graphql_error};

use crate::dto::{ResetPasswordRequest, SessionDto, SignInRequest, SignUpRequest};

/// The identity fields of the GraphQL `Mutation` root. None needs an
/// access token except `resendEmailVerification`. When an identity
/// provider keeps the accounts, each fails with `identity.provider_managed`.
///
/// The fields that hash or check a password, or send an email, are
/// [`Costly`]: an HTTP request runs one of them, as over REST.
pub struct IdentityMutation {
    use_cases: IdentityUseCases,
}

impl IdentityMutation {
    pub fn new(use_cases: IdentityUseCases) -> Self {
        Self { use_cases }
    }

    fn accounts(&self) -> Result<&AccountUseCases> {
        self.use_cases.accounts().map_err(graphql_error)
    }
}

#[Object]
impl IdentityMutation {
    /// Creates an account and signs in. Emails a link to confirm the address.
    #[graphql(guard = "Costly")]
    async fn sign_up(&self, input: SignUpRequest) -> Result<SessionDto> {
        let session = self
            .accounts()?
            .sign_up
            .execute(input.into())
            .await
            .map_err(graphql_error)?;
        Ok(session.into())
    }

    /// Starts a session.
    #[graphql(guard = "Costly")]
    async fn sign_in(&self, input: SignInRequest) -> Result<SessionDto> {
        let session = self
            .accounts()?
            .sign_in
            .execute(input.into())
            .await
            .map_err(graphql_error)?;
        Ok(session.into())
    }

    /// Exchanges a refresh token, once, for new tokens.
    async fn refresh_session(&self, refresh_token: String) -> Result<SessionDto> {
        let session = self
            .accounts()?
            .refresh_session
            .execute(&refresh_token)
            .await
            .map_err(graphql_error)?;
        Ok(session.into())
    }

    /// Ends the session the refresh token belongs to. Always true.
    async fn sign_out(&self, refresh_token: String) -> Result<bool> {
        self.accounts()?
            .sign_out
            .execute(&refresh_token)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Confirms the email address with the token from the emailed link.
    /// Always true.
    async fn verify_email(&self, token: String) -> Result<bool> {
        self.accounts()?
            .verify_email
            .execute(&token)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Emails the signed-in user a new link to confirm their address.
    /// Always true.
    #[graphql(guard = "Costly")]
    async fn resend_email_verification(&self, ctx: &Context<'_>) -> Result<bool> {
        self.accounts()?
            .resend_email_verification
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Emails a password-reset link, if a user has this address. Always
    /// true, so that nobody can find out which addresses have accounts.
    #[graphql(guard = "Costly")]
    async fn request_password_reset(&self, email: String) -> Result<bool> {
        self.accounts()?
            .request_password_reset
            .execute(&email)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Sets a new password with the token from the reset link and signs out
    /// every session. Always true.
    #[graphql(guard = "Costly")]
    async fn reset_password(&self, input: ResetPasswordRequest) -> Result<bool> {
        self.accounts()?
            .reset_password
            .execute(input.into())
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
