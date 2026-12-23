use std::{fmt, sync::Arc};

use identity_domain::{
    AttemptFlow, Credential, CredentialRepository, IdentityError, PasswordHasher, SessionId,
    UserAccounts,
};
use kernel::{Actor, AppError};

use crate::{
    AttemptLimits, IdentityPorts, Session, SessionSettings,
    attempts::{Attempts, Target},
    sessions::SessionIssuer,
};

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
///
/// Attempts are counted first, from the caller's address and at the email,
/// known or not, and those past the limits get `identity.too_many_attempts`
/// before any password is checked.
#[derive(Clone)]
pub struct SignIn {
    accounts: Arc<dyn UserAccounts>,
    credentials: Arc<dyn CredentialRepository>,
    passwords: Arc<dyn PasswordHasher>,
    attempts: Attempts,
    sessions: SessionIssuer,
}

impl SignIn {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings, limits: &AttemptLimits) -> Self {
        Self {
            accounts: ports.accounts.clone(),
            credentials: ports.credentials.clone(),
            passwords: ports.passwords.clone(),
            attempts: Attempts::new(ports.attempts.clone(), limits),
            sessions: SessionIssuer::new(ports, settings),
        }
    }

    /// `actor` is whoever is calling, signed in or not: only its address
    /// counts.
    // authorization: signing in, identity's flow that proves who the caller
    // is by a password, which no policy governs (ADR 0033).
    pub async fn execute(&self, actor: &Actor, input: SignInInput) -> Result<Session, AppError> {
        self.attempts
            .count(AttemptFlow::SignIn, actor, Target::Email(&input.email))
            .await?;
        // Before the account is found: the session is issued as of then,
        // however long checking the password takes (ADR 0074).
        let now = self.sessions.issue_time().await;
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

        let session_id = SessionId::new();
        let session = self
            .sessions
            .issue(
                credential.user_id(),
                session_id,
                credential.is_email_verified(),
                now,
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

    use identity_domain::{
        Credential, CredentialRepository, Password, PasswordHash, PasswordHasher,
    };
    use kernel::{Actor, AppError, ErrorKind, TimeDelta};

    use crate::{
        AttemptLimits, FlowLimits, IdentityPorts, MAX_ACCESS_TOKEN_TTL, SessionSettings, SignIn,
        SignInInput,
        testing::{
            ADDRESS, DeletedWhileUnderWay, Harness, IssuedRefreshTokens, OTHER_ADDRESS, PASSWORD,
            limit,
        },
    };

    fn input(email: &str, password: &str) -> SignInInput {
        SignInInput {
            email: email.to_owned(),
            password: password.to_owned(),
        }
    }

    #[tokio::test]
    async fn past_its_limit_an_account_is_refused_before_any_password_is_checked() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let limits = AttemptLimits {
            sign_in: FlowLimits {
                per_account: limit(2),
                per_address: None,
            },
            ..harness.limits()
        };
        let accounts = harness.accounts_limited(&limits);
        let from = |ip| Actor::anonymous().with_source_ip(ip);
        let sign_in = |actor: Actor, email: &'static str, password: &'static str| {
            let sign_in = accounts.sign_in.clone();
            async move { sign_in.execute(&actor, input(email, password)).await }
        };

        for ip in [ADDRESS, OTHER_ADDRESS] {
            let wrong = sign_in(from(ip), "ada@example.com", "a wrong guess").await;
            assert_eq!(wrong.unwrap_err().code(), "identity.invalid_credentials");
        }
        let checked = harness.password_work();
        let refused = sign_in(from(ADDRESS), "ADA@example.com", PASSWORD)
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::TooManyRequests);
        assert_eq!(refused.code(), "identity.too_many_attempts");
        assert!(refused.retry_after().is_some());
        assert_eq!(harness.password_work(), checked, "no password checked");
        assert!(
            sign_in(Actor::anonymous(), "bob@example.com", PASSWORD)
                .await
                .is_err_and(|err| err.code() == "identity.invalid_credentials"),
            "another account is counted apart"
        );
        for _ in 0..2 {
            let _ = sign_in(Actor::anonymous(), "nobody@example.com", PASSWORD).await;
        }
        let unknown = sign_in(Actor::anonymous(), "nobody@example.com", PASSWORD).await;
        assert_eq!(
            unknown.unwrap_err().code(),
            refused.code(),
            "an email without an account is refused the same way"
        );
    }

    #[tokio::test]
    async fn past_its_limit_an_address_is_refused_whatever_account_it_tries() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let limits = AttemptLimits {
            sign_in: FlowLimits {
                per_address: limit(2),
                per_account: None,
            },
            ..harness.limits()
        };
        let accounts = harness.accounts_limited(&limits);
        let from = Actor::anonymous().with_source_ip(ADDRESS);

        for email in ["bob@example.com", "eve@example.com"] {
            let wrong = accounts
                .sign_in
                .execute(&from, input(email, PASSWORD))
                .await;
            assert_eq!(wrong.unwrap_err().code(), "identity.invalid_credentials");
        }
        let refused = accounts
            .sign_in
            .execute(&from, input("ada@example.com", PASSWORD))
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.too_many_attempts");
        let elsewhere = Actor::anonymous().with_source_ip(OTHER_ADDRESS);
        assert!(
            accounts
                .sign_in
                .execute(&elsewhere, input("ada@example.com", PASSWORD))
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn signing_in_fails_while_attempts_cannot_be_counted() {
        let harness = Harness::new();
        harness.sign_up("ada@example.com").await;
        let checked = harness.password_work();

        let err = harness
            .with_attempts_unreachable()
            .accounts()
            .unwrap()
            .sign_in
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(harness.password_work(), checked);
    }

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
                at: kernel::Timestamp,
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
            &harness.limits(),
        );

        let err = sign_in
            .execute(
                &Actor::anonymous(),
                SignInInput {
                    email: "ada@example.com".to_owned(),
                    password: PASSWORD.to_owned(),
                },
            )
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

    /// Checks `user`'s password only once they have been deleted, by a
    /// sign-in that was past its check of the account, which then takes
    /// long.
    struct CheckedAfterDeletion {
        inner: Arc<dyn PasswordHasher>,
        user: uuid::Uuid,
        deletion: Arc<DeletedWhileUnderWay>,
    }

    #[async_trait::async_trait]
    impl PasswordHasher for CheckedAfterDeletion {
        async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
            self.inner.hash(password).await
        }

        async fn verify(&self, password: &str, hash: &PasswordHash) -> Result<bool, AppError> {
            self.deletion.delete(self.user).await?;
            self.inner.verify(password, hash).await
        }

        async fn verify_decoy(&self, password: &str) -> Result<(), AppError> {
            self.inner.verify_decoy(password).await
        }
    }

    #[tokio::test]
    async fn a_token_signed_in_as_its_user_is_deleted_expires_before_their_entry_however_long_the_sign_in_runs()
     {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        // The instance that deletes her lets a request run 30 seconds, the
        // default. The one she signs in on lets it run ten minutes, and the
        // sign-in takes them, once it has found her account.
        let deletion = Arc::new(DeletedWhileUnderWay::new(
            &harness,
            std::time::Duration::from_secs(30),
            TimeDelta::minutes(10),
        ));
        let ports = harness.ports();
        let sign_in = SignIn::new(
            &IdentityPorts {
                passwords: Arc::new(CheckedAfterDeletion {
                    inner: ports.passwords.clone(),
                    user: ada.user_id,
                    deletion: deletion.clone(),
                }),
                clock: deletion.clock.clone(),
                ..ports.clone()
            },
            SessionSettings {
                access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                ..SessionSettings::default()
            },
            &harness.limits(),
        );

        let late = sign_in
            .execute(&Actor::anonymous(), input("ada@example.com", PASSWORD))
            .await
            .unwrap();

        assert!(!harness.works(&late.access_token).await, "refused at once");
        let expires = ports
            .access_tokens
            .read(&late.access_token)
            .expect("a token the server signed")
            .expires_at;
        let listed_until = deletion.listed_until(&harness);
        assert!(
            listed_until >= expires + TimeDelta::minutes(1),
            "her entry alone refuses the token until it has expired, with a minute for \
             clocks: listed until {listed_until}, the token expires at {expires}"
        );
    }
}
