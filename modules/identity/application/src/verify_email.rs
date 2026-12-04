use std::sync::Arc;

use identity_domain::{
    CredentialRepository, IdentityError, IdentityMailer, OneTimeTokenRepository, TokenHash,
    TokenPurpose, UserAccounts,
};
use kernel::{Actor, AppError, Clock};

use crate::{IdentityPorts, links::issue_link_token};

/// Confirms a user's email address with the token from the link that
/// sign-up sent. Fails with `identity.invalid_link` if the token is
/// unknown, expired or used.
#[derive(Clone)]
pub struct VerifyEmail {
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    credentials: Arc<dyn CredentialRepository>,
    clock: Arc<dyn Clock>,
}

impl VerifyEmail {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            one_time_tokens: ports.one_time_tokens.clone(),
            credentials: ports.credentials.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, token: &str) -> Result<(), AppError> {
        let hash = TokenHash::of(token);
        let now = self.clock.now();
        let token = self
            .one_time_tokens
            .find(&hash)
            .await?
            .filter(|token| token.is_usable_for(TokenPurpose::VerifyEmail, now))
            .ok_or(IdentityError::InvalidLink)?;
        let mut credential = self
            .credentials
            .find(token.user_id())
            .await?
            .ok_or(IdentityError::InvalidLink)?;
        if !self.one_time_tokens.mark_used(&hash, now).await? {
            return Err(IdentityError::InvalidLink.into());
        }

        credential.verify_email(now);
        self.credentials.save(&credential).await
    }
}

/// Emails the signed-in user a new link to confirm their address. Does
/// nothing if it is confirmed already.
///
/// It takes the actor rather than an email address, so that nobody can
/// fill a stranger's inbox with links.
#[derive(Clone)]
pub struct ResendEmailVerification {
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    mailer: Arc<dyn IdentityMailer>,
    clock: Arc<dyn Clock>,
}

impl ResendEmailVerification {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            mailer: ports.mailer.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, actor: &Actor) -> Result<(), AppError> {
        let user_id = actor.require_user()?;
        let nothing_to_verify = self
            .credentials
            .find(user_id)
            .await?
            .is_none_or(|credential| credential.is_email_verified());
        if nothing_to_verify {
            return Ok(());
        }
        let Some(account) = self.accounts.find(user_id).await? else {
            return Ok(());
        };

        let token = issue_link_token(
            &*self.one_time_tokens,
            &*self.clock,
            user_id,
            TokenPurpose::VerifyEmail,
        )
        .await?;
        self.mailer.send_email_verification(&account, &token).await
    }
}

#[cfg(test)]
mod tests {
    use kernel::Actor;

    use crate::testing::{Harness, PASSWORD};

    #[tokio::test]
    async fn the_link_verifies_the_email_once() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let token = harness
            .mailer
            .last_link("verify-email", "ada@example.com")
            .unwrap();

        harness
            .use_cases
            .verify_email
            .execute(&token)
            .await
            .unwrap();
        let again = harness
            .use_cases
            .verify_email
            .execute(&token)
            .await
            .unwrap_err();

        assert_eq!(again.code(), "identity.invalid_link");
        let signed_in = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        assert!(signed_in.email_verified);
        assert_eq!(signed_in.user_id, session.user_id);
    }

    #[tokio::test]
    async fn resending_sends_a_new_link_until_the_email_is_verified() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let first = harness.mailer.last_link("verify-email", "ada@example.com");
        let ada = Actor::user(session.user_id, Vec::<String>::new());
        let resend = &harness.use_cases.resend_email_verification;

        resend.execute(&ada).await.unwrap();
        let second = harness.mailer.last_link("verify-email", "ada@example.com");
        assert_ne!(second, first);

        harness
            .use_cases
            .verify_email
            .execute(&second.unwrap())
            .await
            .unwrap();
        resend.execute(&ada).await.unwrap();
        assert_eq!(harness.mailer.count("verify-email"), 2);

        let anonymous = resend.execute(&Actor::Anonymous).await.unwrap_err();
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
