use std::{fmt, sync::Arc};

use identity_domain::{
    Credential, CredentialRepository, IdentityError, IdentityMailer, OneTimeTokenRepository,
    Password, PasswordHasher, RefreshTokenRepository, RevokedTokens, TokenHash, TokenPurpose,
    UserAccounts,
};
use kernel::{AppError, Clock};

use crate::{IdentityPorts, SessionSettings, links::issue_link_token};

/// Emails a link to reset the password to `email`, if a user has that
/// address. Succeeds either way, so that nobody can find out which
/// addresses have accounts.
#[derive(Clone)]
pub struct RequestPasswordReset {
    accounts: Arc<dyn UserAccounts>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    mailer: Arc<dyn IdentityMailer>,
    clock: Arc<dyn Clock>,
}

impl RequestPasswordReset {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            mailer: ports.mailer.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, email: &str) -> Result<(), AppError> {
        let Some(account) = self.accounts.find_by_email(email).await? else {
            return Ok(());
        };
        let token = issue_link_token(
            &*self.one_time_tokens,
            &*self.clock,
            account.id,
            TokenPurpose::ResetPassword,
        )
        .await?;
        self.mailer.send_password_reset(&account, &token).await
    }
}

/// Input of [`ResetPassword`].
#[derive(Clone)]
pub struct ResetPasswordInput {
    /// The token from the reset link.
    pub token: String,
    pub password: String,
}

/// Written by hand so that the token and password never reach the logs.
impl fmt::Debug for ResetPasswordInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResetPasswordInput")
            .field("token", &"<redacted>")
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Sets a new password with the token from a reset link, then signs the
/// user out everywhere, access tokens included, and voids their other
/// reset links. The link proves that the user reads their email, so it
/// confirms the address too.
///
/// A user who has no password yet, because sign-up failed half way, gets
/// one: this is how such accounts are repaired.
#[derive(Clone)]
pub struct ResetPassword {
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    credentials: Arc<dyn CredentialRepository>,
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    revoked: Arc<dyn RevokedTokens>,
    passwords: Arc<dyn PasswordHasher>,
    clock: Arc<dyn Clock>,
    settings: SessionSettings,
}

impl ResetPassword {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            one_time_tokens: ports.one_time_tokens.clone(),
            credentials: ports.credentials.clone(),
            refresh_tokens: ports.refresh_tokens.clone(),
            revoked: ports.revoked_tokens.clone(),
            passwords: ports.passwords.clone(),
            clock: ports.clock.clone(),
            settings,
        }
    }

    pub async fn execute(&self, input: ResetPasswordInput) -> Result<(), AppError> {
        let password = Password::parse(&input.password)?;
        let hash = TokenHash::of(&input.token);
        let now = self.clock.now();
        let token = self
            .one_time_tokens
            .find(&hash)
            .await?
            .filter(|token| token.is_usable_for(TokenPurpose::ResetPassword, now))
            .ok_or(IdentityError::InvalidLink)?;
        let password_hash = self.passwords.hash(&password).await?;
        if !self.one_time_tokens.mark_used(&hash, now).await? {
            return Err(IdentityError::InvalidLink.into());
        }

        let user_id = token.user_id();
        let mut credential = match self.credentials.find(user_id).await? {
            Some(mut credential) => {
                credential.change_password(password_hash, now);
                credential
            }
            None => Credential::new(user_id, password_hash, now),
        };
        credential.verify_email(now);
        self.credentials.save(&credential).await?;

        self.one_time_tokens
            .invalidate_all(user_id, TokenPurpose::ResetPassword, now)
            .await?;
        // The sessions that issued a token lately, revoked before or not,
        // so that if listing them fails, the next reset lists them again.
        let ttl = self.settings.revocation_ttl();
        let sessions = self
            .refresh_tokens
            .revoke_all(user_id, now, now - ttl)
            .await?;
        self.revoked.revoke_sessions(&sessions, ttl).await
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;
    use crate::testing::{Harness, PASSWORD};

    const NEW_PASSWORD: &str = "a brand new passphrase";

    fn input(token: &str, password: &str) -> ResetPasswordInput {
        ResetPasswordInput {
            token: token.to_owned(),
            password: password.to_owned(),
        }
    }

    #[tokio::test]
    async fn resets_the_password_and_signs_out_everywhere() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        harness
            .accounts
            .request_password_reset
            .execute("ada@example.com")
            .await
            .unwrap();
        let token = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();

        harness
            .accounts
            .reset_password
            .execute(input(&token, NEW_PASSWORD))
            .await
            .unwrap();

        assert!(harness.sign_in("ada@example.com", PASSWORD).await.is_err());
        assert!(
            !harness.works(&session.access_token).await,
            "the old session's access tokens stop"
        );
        let signed_in = harness
            .sign_in("ada@example.com", NEW_PASSWORD)
            .await
            .unwrap();
        assert!(signed_in.email_verified, "the link proved the address");
        assert!(harness.works(&signed_in.access_token).await);
        let old_session = harness
            .accounts
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .unwrap_err();
        assert_eq!(old_session.code(), "identity.invalid_refresh_token");
        let reused = harness
            .accounts
            .reset_password
            .execute(input(&token, NEW_PASSWORD))
            .await
            .unwrap_err();
        assert_eq!(reused.code(), "identity.invalid_link");
    }

    #[tokio::test]
    async fn unknown_emails_get_no_link_and_no_error() {
        let harness = Harness::new();

        harness
            .accounts
            .request_password_reset
            .execute("nobody@example.com")
            .await
            .unwrap();

        assert_eq!(harness.mailer.count("reset-password"), 0);
    }

    #[tokio::test]
    async fn links_expire_and_only_work_for_their_purpose() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let verify = harness
            .mailer
            .last_link("verify-email", "ada@example.com")
            .unwrap();
        harness
            .accounts
            .request_password_reset
            .execute("ada@example.com")
            .await
            .unwrap();
        let reset = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .unwrap();

        let wrong_purpose = harness
            .accounts
            .reset_password
            .execute(input(&verify, NEW_PASSWORD))
            .await
            .unwrap_err();
        let expired = harness
            .accounts_at(TimeDelta::hours(1))
            .reset_password
            .execute(input(&reset, NEW_PASSWORD))
            .await
            .unwrap_err();
        let weak = harness
            .accounts
            .reset_password
            .execute(input(&reset, "short"))
            .await
            .unwrap_err();

        assert_eq!(wrong_purpose.code(), "identity.invalid_link");
        assert_eq!(expired.code(), "identity.invalid_link");
        assert_eq!(weak.code(), "identity.weak_password");
    }
}
