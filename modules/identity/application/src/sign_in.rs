use std::{fmt, sync::Arc};

use identity_domain::{
    CredentialRepository, IdentityError, PasswordHasher, SessionId, UserAccounts,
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

        self.sessions
            .issue(
                credential.user_id(),
                SessionId::new(),
                credential.is_email_verified(),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::{Harness, PASSWORD};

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
