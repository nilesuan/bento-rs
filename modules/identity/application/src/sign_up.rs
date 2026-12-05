use std::{fmt, sync::Arc};

use identity_domain::{
    Credential, CredentialRepository, IdentityError, IdentityMailer, OneTimeTokenRepository,
    Password, PasswordHasher, SessionId, TokenPurpose, UserAccounts,
};
use kernel::{AppError, Clock};

use crate::{
    IdentityPorts, Session, SessionSettings, links::issue_link_token, sessions::SessionIssuer,
};

/// Input of [`SignUp`].
#[derive(Clone)]
pub struct SignUpInput {
    pub email: String,
    pub name: String,
    pub password: String,
}

/// Written by hand so that the password never reaches the logs.
impl fmt::Debug for SignUpInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignUpInput")
            .field("email", &self.email)
            .field("name", &self.name)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Creates a user (in the users module) with a password, emails them a
/// link to confirm their address, and signs them in.
///
/// An email that is already registered fails with `users.email_taken`,
/// which tells the caller that the address has an account. Most products
/// accept this for sign-up; put rate limiting in front of it. If a password
/// reset for the new account lands before sign-up stores its password, the
/// reset's password stands and sign-up fails with `identity.account_exists`.
#[derive(Clone)]
pub struct SignUp {
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    passwords: Arc<dyn PasswordHasher>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    mailer: Arc<dyn IdentityMailer>,
    clock: Arc<dyn Clock>,
    sessions: SessionIssuer,
}

impl SignUp {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            passwords: ports.passwords.clone(),
            one_time_tokens: ports.one_time_tokens.clone(),
            mailer: ports.mailer.clone(),
            clock: ports.clock.clone(),
            sessions: SessionIssuer::new(ports, settings),
        }
    }

    pub async fn execute(&self, input: SignUpInput) -> Result<Session, AppError> {
        // Check and hash the password before creating the user, so that a
        // weak password leaves nothing behind.
        let password = Password::parse(&input.password)?;
        let password_hash = self.passwords.hash(&password).await?;

        // There is no transaction across modules. If a step below fails, the
        // user exists without a password; a password reset repairs that. A
        // reset can also land before the insert below, from whoever controls
        // the mailbox: their password stands, and this sign-up fails.
        let account = self.accounts.register(&input.email, &input.name).await?;
        let inserted = self
            .credentials
            .insert(&Credential::new(
                account.id,
                password_hash,
                self.clock.now(),
            ))
            .await?;
        if !inserted {
            return Err(IdentityError::AccountExists.into());
        }

        let token = issue_link_token(
            &*self.one_time_tokens,
            &*self.clock,
            account.id,
            TokenPurpose::VerifyEmail,
        )
        .await?;
        self.mailer
            .send_email_verification(&account, &token)
            .await?;

        self.sessions
            .issue(account.id, SessionId::new(), false)
            .await
    }
}

#[cfg(test)]
mod tests {
    use kernel::ErrorKind;

    use super::*;
    use crate::testing::{Harness, PASSWORD};

    #[tokio::test]
    async fn signs_a_user_up_and_in_and_sends_a_verification_link() {
        let harness = Harness::new();

        let session = harness.sign_up("ada@example.com").await;

        assert!(!session.email_verified);
        assert_eq!(session.expires_in_secs, 15 * 60);
        let actor = harness
            .use_cases
            .authenticate
            .execute(&session.access_token)
            .await
            .unwrap();
        assert!(actor.is(session.user_id));
        assert!(
            harness
                .mailer
                .last_link("verify-email", "ada@example.com")
                .is_some()
        );
    }

    #[tokio::test]
    async fn a_weak_password_creates_nothing() {
        let harness = Harness::new();

        let err = harness
            .use_cases
            .sign_up
            .execute(SignUpInput {
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
                password: "short".to_owned(),
            })
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.weak_password");
        assert_eq!(err.kind(), ErrorKind::Validation);
        assert!(harness.accounts.all().is_empty());
        assert!(
            !format!(
                "{:?}",
                SignUpInput {
                    email: String::new(),
                    name: String::new(),
                    password: PASSWORD.to_owned(),
                }
            )
            .contains(PASSWORD)
        );
    }

    /// A password reset that lands between registering the account and
    /// storing its first credential: what the mailbox's owner chose stands.
    #[tokio::test]
    async fn a_password_reset_that_lands_first_is_kept() {
        struct ResetFirst(Arc<dyn CredentialRepository>);

        #[async_trait::async_trait]
        impl CredentialRepository for ResetFirst {
            async fn find(&self, user_id: uuid::Uuid) -> Result<Option<Credential>, AppError> {
                self.0.find(user_id).await
            }

            async fn verify_email(
                &self,
                user_id: uuid::Uuid,
                at: chrono::DateTime<chrono::Utc>,
            ) -> Result<(), AppError> {
                self.0.verify_email(user_id, at).await
            }

            async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
                let mut recovered = credential.clone();
                recovered.change_password(
                    identity_domain::PasswordHash::from_phc("$argon2id$recovered"),
                    credential.created_at(),
                );
                assert!(self.0.insert(&recovered).await?);
                self.0.insert(credential).await
            }
        }

        let harness = Harness::new();
        let ports = harness.ports();
        let sign_up = SignUp::new(
            &IdentityPorts {
                credentials: Arc::new(ResetFirst(ports.credentials.clone())),
                ..ports.clone()
            },
            crate::SessionSettings::default(),
        );

        let err = sign_up
            .execute(SignUpInput {
                email: "ada@example.com".to_owned(),
                name: "Ada".to_owned(),
                password: PASSWORD.to_owned(),
            })
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.account_exists");
        assert_eq!(err.kind(), ErrorKind::Conflict);
        let account = harness.accounts.all().remove(0);
        let stored = ports.credentials.find(account.id).await.unwrap().unwrap();
        assert_eq!(stored.password_hash().as_str(), "$argon2id$recovered");
    }
}
