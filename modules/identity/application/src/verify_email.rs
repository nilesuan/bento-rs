use std::sync::Arc;

use identity_domain::{
    AttemptFlow, CredentialRepository, IdentityError, IdentityMailer, OneTimeTokenRepository,
    TokenHash, TokenPurpose, UserAccounts,
};
use kernel::{Actor, AppError, Clock};

use crate::{
    AttemptLimits, IdentityPorts,
    accounts::find_account,
    attempts::{Attempts, Target},
    links::issue_link_token,
};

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
        self.credentials
            .find(token.user_id())
            .await?
            .ok_or(IdentityError::InvalidLink)?;
        if !self.one_time_tokens.mark_used(&hash, now).await? {
            return Err(IdentityError::InvalidLink.into());
        }

        self.credentials.verify_email(token.user_id(), now).await
    }
}

/// Emails the signed-in user a new link to confirm their address. Does
/// nothing if it is confirmed already.
///
/// It takes the actor rather than an email address, so that nobody can
/// fill a stranger's inbox with links. Nor can someone who signed up with
/// a stranger's address: attempts are counted first, from the caller's
/// address and at the user, and those past the limits get
/// `identity.too_many_attempts` and send nothing.
#[derive(Clone)]
pub struct ResendEmailVerification {
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    mailer: Arc<dyn IdentityMailer>,
    clock: Arc<dyn Clock>,
    attempts: Attempts,
}

impl ResendEmailVerification {
    pub fn new(ports: &IdentityPorts, limits: &AttemptLimits) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            mailer: ports.mailer.clone(),
            clock: ports.clock.clone(),
            attempts: Attempts::new(ports.attempts.clone(), ports.clock.clone(), limits),
        }
    }

    // authorization: resending a verification link acts only on the
    // caller's own address, and needs a person (`actor.require_user()`),
    // with no policy (ADR 0033).
    pub async fn execute(&self, actor: &Actor) -> Result<(), AppError> {
        let user_id = actor.require_user()?;
        self.attempts
            .count(AttemptFlow::EmailVerification, actor, Target::User(user_id))
            .await?;
        let nothing_to_verify = self
            .credentials
            .find(user_id)
            .await?
            .is_none_or(|credential| credential.is_email_verified());
        if nothing_to_verify {
            return Ok(());
        }
        let Some(account) = find_account(&*self.accounts, user_id).await? else {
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
    use kernel::{Actor, ErrorKind};

    use crate::{
        AttemptLimits, FlowLimits,
        testing::{Harness, PASSWORD, limit},
    };

    #[tokio::test]
    async fn the_link_verifies_the_email_once() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let token = harness
            .mailer
            .last_link("verify-email", "ada@example.com")
            .unwrap();

        harness.accounts.verify_email.execute(&token).await.unwrap();
        let again = harness
            .accounts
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
        let ada = Actor::user(session.user_id);
        let resend = &harness.accounts.resend_email_verification;

        resend.execute(&ada).await.unwrap();
        let second = harness.mailer.last_link("verify-email", "ada@example.com");
        assert_ne!(second, first);

        harness
            .accounts
            .verify_email
            .execute(&second.unwrap())
            .await
            .unwrap();
        resend.execute(&ada).await.unwrap();
        assert_eq!(harness.mailer.count("verify-email"), 2);

        let anonymous = resend.execute(&Actor::anonymous()).await.unwrap_err();
        assert_eq!(anonymous.code(), "authentication.required");
    }

    #[tokio::test]
    async fn past_its_limit_a_user_gets_no_more_links() {
        let harness = Harness::new();
        let ada = Actor::user(harness.sign_up("ada@example.com").await.user_id);
        let bob = Actor::user(harness.sign_up("bob@example.com").await.user_id);
        let limits = AttemptLimits {
            email_verification: FlowLimits {
                per_account: limit(2),
                per_address: None,
            },
            ..harness.limits()
        };
        let resend = harness.accounts_limited(&limits).resend_email_verification;

        for _ in 0..2 {
            resend.execute(&ada).await.unwrap();
        }
        let refused = resend.execute(&ada).await.unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::TooManyRequests);
        assert_eq!(refused.code(), "identity.too_many_attempts");
        assert_eq!(harness.mailer.count("verify-email"), 2 + 2);
        resend.execute(&bob).await.unwrap();
        let anonymous = resend.execute(&Actor::anonymous()).await.unwrap_err();
        assert_eq!(
            anonymous.code(),
            "authentication.required",
            "a caller who is nobody is not counted"
        );
    }

    #[tokio::test]
    async fn no_link_is_resent_while_attempts_cannot_be_counted() {
        let harness = Harness::new();
        let ada = Actor::user(harness.sign_up("ada@example.com").await.user_id);

        let err = harness
            .with_attempts_unreachable()
            .accounts()
            .unwrap()
            .resend_email_verification
            .execute(&ada)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(harness.mailer.count("verify-email"), 1, "sign-up's own");
    }
}
