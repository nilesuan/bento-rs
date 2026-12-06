use std::{fmt, sync::Arc};

use identity_domain::{
    Credential, CredentialRepository, IdentityError, PasswordHasher, SessionId, UserAccounts,
};
use kernel::AppError;

use crate::{IdentityPorts, Session, SessionSettings, sessions::SessionIssuer};

/// Input of [`SignIn`].
#[derive(Clone)]
pub struct SignInInput {
    pub email: String,
    pub password: String,
}

/// Written by hand so that the password never reaches the logs.
impl fmt::Debug for SignInInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignInInput")
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Checks an email and password and starts a new session.
///
/// Every failure is the same `identity.invalid_credentials`, and an unknown
/// email takes as long to reject as a wrong password, so that nobody can
/// find out which emails have accounts.
#[derive(Clone)]
pub struct SignIn {
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    passwords: Arc<dyn PasswordHasher>,
    sessions: SessionIssuer,
}

impl SignIn {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            passwords: ports.passwords.clone(),
            sessions: SessionIssuer::new(ports, settings),
        }
    }

    pub async fn execute(&self, input: SignInInput) -> Result<Session, AppError> {
        let credential = match self.accounts.find_by_email(&input.email).await? {
            Some(account) => self.credentials.find(account.id).await?,
            None => None,
        };
        let Some(credential) = credential else {
            self.passwords.verify_decoy(&input.password).await?;
            return Err(IdentityError::InvalidCredentials.into());
        };
        if !self
            .passwords
            .verify(&input.password, credential.password_hash())
            .await?
        {
            return Err(IdentityError::InvalidCredentials.into());
        }

        let _permit = self
            .accounts
            .admit(credential.user_id())
            .await?
            .ok_or(IdentityError::InvalidCredentials)?;
        let session_id = SessionId::new();
        let session = self
            .sessions
            .issue(
                credential.user_id(),
                session_id,
                credential.is_email_verified(),
            )
            .await?;
        // A password reset that commits while the password above is being
        // checked revokes the sessions it finds, which may not include this
        // one: it is signed in with the password the reset replaced.
        let stored = self.credentials.find(credential.user_id()).await?;
        if stored.as_ref().map(Credential::password_hash) != Some(credential.password_hash()) {
            self.sessions.revoke(session_id).await?;
            return Err(IdentityError::InvalidCredentials.into());
        }
        Ok(session)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use identity_domain::{Credential, CredentialRepository, PasswordHash};
    use kernel::AppError;

    use crate::{
        IdentityPorts, SessionSettings, SignIn, SignInInput,
        testing::{Harness, IssuedRefreshTokens, PASSWORD},
    };

    /// A password reset that commits while sign-in checks the old password:
    /// the second read finds the new one.
    #[tokio::test]
    async fn a_password_reset_during_sign_in_ends_the_session_it_began() {
        struct ResetDuring(Arc<dyn CredentialRepository>, AtomicBool);

        #[async_trait::async_trait]
        impl CredentialRepository for ResetDuring {
            async fn find(&self, user_id: uuid::Uuid) -> Result<Option<Credential>, AppError> {
                let reset = self.1.swap(true, Ordering::SeqCst);
                Ok(self.0.find(user_id).await?.map(|mut credential| {
                    if reset {
                        let at = credential.created_at();
                        credential.change_password(PasswordHash::from_phc("$argon2id$new"), at);
                    }
                    credential
                }))
            }

            async fn verify_email(
                &self,
                user_id: uuid::Uuid,
                at: chrono::DateTime<chrono::Utc>,
            ) -> Result<(), AppError> {
                self.0.verify_email(user_id, at).await
            }

            async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
                self.0.insert(credential).await
            }

            async fn delete(&self, user_id: uuid::Uuid) -> Result<(), AppError> {
                self.0.delete(user_id).await
            }
        }

        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let ports = harness.ports();
        let issued = Arc::new(IssuedRefreshTokens::new(ports.refresh_tokens.clone()));
        let sign_in = SignIn::new(
            &IdentityPorts {
                credentials: Arc::new(ResetDuring(
                    ports.credentials.clone(),
                    AtomicBool::new(false),
                )),
                refresh_tokens: issued.clone(),
                ..ports.clone()
            },
            SessionSettings::default(),
        );

        let err = sign_in
            .execute(SignInInput {
                email: "ada@example.com".to_owned(),
                password: PASSWORD.to_owned(),
            })
            .await
            .unwrap_err();

        assert_eq!(err.code(), "identity.invalid_credentials");
        assert!(issued.all_revoked().await, "the session was revoked");
    }

    #[tokio::test]
    async fn signs_in_with_the_right_password_in_any_email_case() {
        let harness = Harness::new();
        let signed_up = harness.sign_up("ada@example.com").await;

        let session = harness.sign_in("ADA@example.com", PASSWORD).await.unwrap();

        assert_eq!(session.user_id, signed_up.user_id);
        assert_ne!(session.refresh_token, signed_up.refresh_token);
    }

    #[tokio::test]
    async fn a_wrong_password_and_an_unknown_email_fail_the_same_way() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;

        let wrong = harness
            .sign_in("ada@example.com", "not the password")
            .await
            .unwrap_err();
        let unknown = harness
            .sign_in("bob@example.com", PASSWORD)
            .await
            .unwrap_err();

        assert_eq!(wrong.code(), "identity.invalid_credentials");
        assert_eq!(unknown.code(), wrong.code());
        assert_eq!(unknown.message(), wrong.message());
    }
}
