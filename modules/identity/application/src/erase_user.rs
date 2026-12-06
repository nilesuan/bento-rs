use std::sync::Arc;

use async_trait::async_trait;
use identity_domain::{
    CredentialRepository, ExternalIdentityRepository, OneTimeTokenRepository,
    RefreshTokenRepository, RevokedTokens,
};
use kernel::{AppError, ErasedUser, UserEraser};

use crate::sessions::REVOCATION_TTL;

/// Every store in which the identity module keeps something about a user,
/// whoever keeps the accounts: a project that moved from passwords to an
/// identity provider, or back, still holds what the other kept. `server`
/// builds it from the same adapters as the use cases.
#[derive(Clone)]
pub struct IdentityStores {
    pub credentials: Arc<dyn CredentialRepository>,
    pub refresh_tokens: Arc<dyn RefreshTokenRepository>,
    pub one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    pub external_identities: Arc<dyn ExternalIdentityRepository>,
    pub revoked_tokens: Arc<dyn RevokedTokens>,
}

/// The identity module's [`UserEraser`]: stops a deleted user's access
/// tokens, then deletes their sessions, the tokens of their email links,
/// their password and the links to their identity at a provider. It runs
/// first, so that nothing the user does with a token they still hold
/// outlasts the erasure of the rest (ADR 0042).
///
/// Session issuance and password resets hold a live account through their
/// writes. Link tokens go before credentials so retries are idempotent.
///
/// The access tokens stop at once, as a deleted service account's do
/// (ADR 0026): they name the user, and are refused until they expire.
/// Behind an identity provider, the provider keeps the account: a token it
/// issues makes the account here again, so delete the user there first.
#[derive(Clone)]
pub struct EraseUserIdentity {
    stores: IdentityStores,
    revocation_ttl: chrono::TimeDelta,
}

impl EraseUserIdentity {
    pub fn new(stores: IdentityStores) -> Self {
        Self {
            stores,
            revocation_ttl: REVOCATION_TTL,
        }
    }

    /// Cover the full lifetime of a token minted by an already running
    /// request, including one served by an older build during rollout.
    pub fn with_request_timeout(mut self, timeout: std::time::Duration) -> Result<Self, AppError> {
        self.revocation_ttl = chrono::TimeDelta::from_std(timeout)
            .ok()
            .and_then(|window| REVOCATION_TTL.checked_add(&window))
            .ok_or_else(|| AppError::internal("request timeout exceeds revocation range"))?;
        Ok(self)
    }
}

#[async_trait]
impl UserEraser for EraseUserIdentity {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        // The list first, so that the user's tokens stop even if a store
        // fails afterwards; the next try deletes the rest.
        self.stores
            .revoked_tokens
            .revoke_principal(user.id, self.revocation_ttl)
            .await?;
        self.stores.refresh_tokens.delete_all(user.id).await?;
        self.stores.one_time_tokens.delete_all(user.id).await?;
        self.stores.credentials.delete(user.id).await?;
        self.stores.external_identities.unlink_all(user.id).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use chrono::{DateTime, Utc};
    use identity_domain::{
        Account, Credential, ExternalIdentityRepository, OneTimeToken, PasswordHash, TokenHash,
        TokenPurpose, UserAccounts,
    };
    use identity_infrastructure::InMemoryExternalIdentityRepository;
    use kernel::ErrorKind;
    use uuid::Uuid;

    use super::*;
    use crate::{
        AccountUseCases, IdentityPorts, ResetPassword, ResetPasswordInput, SessionSettings,
        testing::{Accounts, Harness, PASSWORD, UnreachableRevokedTokens, provider_claims},
    };

    fn stores(
        harness: &Harness,
        identities: &Arc<InMemoryExternalIdentityRepository>,
    ) -> IdentityStores {
        let ports = harness.ports();
        IdentityStores {
            credentials: ports.credentials,
            refresh_tokens: ports.refresh_tokens,
            one_time_tokens: ports.one_time_tokens,
            external_identities: identities.clone(),
            revoked_tokens: ports.revoked_tokens,
        }
    }

    fn erased(id: Uuid) -> ErasedUser {
        ErasedUser {
            id,
            email: "ada@example.com".to_owned(),
            until: kernel::Clock::now(&kernel::SystemClock),
        }
    }

    #[tokio::test]
    async fn stops_the_users_tokens_and_deletes_what_identity_kept_about_them() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let bob = harness.sign_up("bob@example.com").await;
        let link = harness
            .mailer
            .last_link("verify-email", "ada@example.com")
            .expect("a verification link");
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let at_the_provider = provider_claims("ada").identity;
        identities
            .link(&at_the_provider, ada.user_id, harness.now())
            .await
            .unwrap();
        let eraser = EraseUserIdentity::new(stores(&harness, &identities));
        let ports = harness.ports();

        eraser.erase_user(&erased(ada.user_id)).await.unwrap();
        eraser.erase_user(&erased(ada.user_id)).await.unwrap();

        assert!(!harness.works(&ada.access_token).await, "refused at once");
        assert_eq!(ports.credentials.find(ada.user_id).await.unwrap(), None);
        assert_eq!(
            ports
                .refresh_tokens
                .find(&TokenHash::of(&ada.refresh_token))
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            ports
                .one_time_tokens
                .find(&TokenHash::of(&link))
                .await
                .unwrap(),
            None
        );
        assert_eq!(identities.find(&at_the_provider).await.unwrap(), None);
        assert!(
            harness.works(&bob.access_token).await,
            "others are left alone"
        );
        assert!(harness.sign_in("bob@example.com", PASSWORD).await.is_ok());
    }

    #[tokio::test]
    async fn revocation_outlasts_a_token_minted_at_the_request_deadline() {
        use chrono::TimeDelta;
        use identity_domain::SessionId;
        struct Revocation(Mutex<Option<TimeDelta>>);
        #[async_trait]
        impl RevokedTokens for Revocation {
            async fn revoke_principal(&self, _: Uuid, ttl: TimeDelta) -> Result<(), AppError> {
                *self.0.lock().unwrap() = Some(ttl);
                Ok(())
            }
            async fn revoke_sessions(&self, _: &[SessionId], _: TimeDelta) -> Result<(), AppError> {
                unreachable!()
            }
            async fn is_revoked(
                &self,
                _: Uuid,
                _: Option<SessionId>,
                _: DateTime<Utc>,
            ) -> Result<bool, AppError> {
                unreachable!()
            }
        }
        let list = Arc::new(Revocation(Mutex::new(None)));
        let eraser = EraseUserIdentity::new(IdentityStores {
            revoked_tokens: list.clone(),
            ..stores(&Harness::new(), &Arc::default())
        })
        .with_request_timeout(std::time::Duration::from_secs(300))
        .unwrap();
        eraser.erase_user(&erased(Uuid::now_v7())).await.unwrap();
        assert!(
            list.0.lock().unwrap().unwrap() >= crate::MAX_ACCESS_TOKEN_TTL + TimeDelta::minutes(6)
        );
    }

    #[tokio::test]
    async fn changes_nothing_while_the_list_of_revoked_tokens_cannot_answer() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let eraser = EraseUserIdentity::new(IdentityStores {
            revoked_tokens: Arc::new(UnreachableRevokedTokens),
            ..stores(&harness, &identities)
        });

        let err = eraser.erase_user(&erased(ada.user_id)).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert!(
            harness
                .ports()
                .credentials
                .find(ada.user_id)
                .await
                .unwrap()
                .is_some(),
            "nothing is deleted before the tokens stop"
        );
    }

    /// The users module and the erasure's first pass, deleting a user while
    /// a request that has found their account goes on.
    #[derive(Clone)]
    struct DeletedMeanwhile {
        users: Arc<Accounts>,
        eraser: EraseUserIdentity,
    }

    impl DeletedMeanwhile {
        async fn delete(&self, id: Uuid) -> Result<(), AppError> {
            self.users.remove(id);
            self.eraser.erase_user(&erased(id)).await
        }
    }

    /// Credentials that are read only once the user has been deleted, as by
    /// a refresh that was past its check of the account.
    struct CredentialsReadLate {
        inner: Arc<dyn CredentialRepository>,
        meanwhile: DeletedMeanwhile,
    }

    #[async_trait]
    impl CredentialRepository for CredentialsReadLate {
        async fn find(&self, user_id: Uuid) -> Result<Option<Credential>, AppError> {
            self.meanwhile.delete(user_id).await?;
            self.inner.find(user_id).await
        }

        async fn verify_email(&self, user_id: Uuid, at: DateTime<Utc>) -> Result<(), AppError> {
            self.inner.verify_email(user_id, at).await
        }

        async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
            self.inner.insert(credential).await
        }

        async fn delete(&self, user_id: Uuid) -> Result<(), AppError> {
            self.inner.delete(user_id).await
        }
    }

    /// Accounts that, once found by address, are deleted before the
    /// request that found one goes on, as a reset request may be.
    struct FoundThenDeleted(DeletedMeanwhile);

    #[async_trait]
    impl UserAccounts for FoundThenDeleted {
        async fn admit(&self, id: Uuid) -> Result<Option<kernel::UserPermit>, AppError> {
            self.0.users.admit(id).await
        }

        async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
            self.0.users.register(email, name).await
        }

        async fn register_with_id(
            &self,
            id: Uuid,
            email: &str,
            name: &str,
        ) -> Result<Account, AppError> {
            self.0.users.register_with_id(id, email, name).await
        }

        async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
            self.0.users.find(id).await
        }

        async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
            let found = self.0.users.find_by_email(email).await?;
            if let Some(account) = &found {
                self.0.delete(account.id).await?;
            }
            Ok(found)
        }
    }

    fn meanwhile(harness: &Harness) -> DeletedMeanwhile {
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        DeletedMeanwhile {
            users: harness.users.clone(),
            eraser: EraseUserIdentity::new(stores(harness, &identities)),
        }
    }

    #[tokio::test]
    async fn refresh_cannot_save_a_session_after_deletion() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let meanwhile = meanwhile(&harness);
        let ports = harness.ports();
        let refresh = AccountUseCases::new(
            &IdentityPorts {
                credentials: Arc::new(CredentialsReadLate {
                    inner: ports.credentials.clone(),
                    meanwhile: meanwhile.clone(),
                }),
                ..ports.clone()
            },
            SessionSettings::default(),
        )
        .refresh_session;

        // Past its check of her account when she is deleted, and the
        // erasure's first pass runs.
        assert_eq!(
            refresh
                .execute(&ada.refresh_token)
                .await
                .unwrap_err()
                .code(),
            "identity.invalid_refresh_token"
        );
        assert!(!harness.works(&ada.access_token).await);
    }

    #[tokio::test]
    async fn reset_request_cannot_save_a_link_after_deletion() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let meanwhile = meanwhile(&harness);
        let ports = harness.ports();
        let request = AccountUseCases::new(
            &IdentityPorts {
                accounts: Arc::new(FoundThenDeleted(meanwhile.clone())),
                ..ports.clone()
            },
            SessionSettings::default(),
        )
        .request_password_reset;

        // Past its check of her account when she is deleted, and the
        // erasure's first pass runs; admission must refuse the stale lookup.
        request.execute("ada@example.com").await.unwrap();
        assert!(
            harness
                .mailer
                .last_link("reset-password", "ada@example.com")
                .is_none()
        );
        assert!(ports.credentials.find(ada.user_id).await.unwrap().is_none());
    }

    /// The tokens of email links, one of which is followed just before the
    /// pass deletes them: a reset that ends while the pass runs.
    struct FollowedDuringThePass {
        inner: Arc<dyn OneTimeTokenRepository>,
        reset: ResetPassword,
        link: Mutex<Option<String>>,
    }

    #[async_trait]
    impl OneTimeTokenRepository for FollowedDuringThePass {
        async fn insert(&self, token: &OneTimeToken) -> Result<(), AppError> {
            self.inner.insert(token).await
        }

        async fn find(&self, hash: &TokenHash) -> Result<Option<OneTimeToken>, AppError> {
            self.inner.find(hash).await
        }

        async fn mark_used(&self, hash: &TokenHash, at: DateTime<Utc>) -> Result<bool, AppError> {
            self.inner.mark_used(hash, at).await
        }

        async fn reset_password(
            &self,
            user_id: Uuid,
            hash: &TokenHash,
            password: PasswordHash,
            at: DateTime<Utc>,
        ) -> Result<(), AppError> {
            self.inner.reset_password(user_id, hash, password, at).await
        }

        async fn invalidate_all(
            &self,
            user_id: Uuid,
            purpose: TokenPurpose,
            at: DateTime<Utc>,
        ) -> Result<(), AppError> {
            self.inner.invalidate_all(user_id, purpose, at).await
        }

        async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
            let link = self.link.lock().unwrap().take();
            if let Some(token) = link {
                let err = self
                    .reset
                    .execute(ResetPasswordInput {
                        token,
                        password: "a brand new passphrase".to_owned(),
                    })
                    .await
                    .unwrap_err();
                assert_eq!(err.code(), "identity.invalid_link");
            }
            self.inner.delete_all(user_id).await
        }
    }

    #[tokio::test]
    async fn a_reset_that_ends_while_a_pass_runs_leaves_no_password() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        harness
            .accounts
            .request_password_reset
            .execute("ada@example.com")
            .await
            .unwrap();
        let link = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .expect("a reset link");
        harness.users.remove(ada.user_id);
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let ports = harness.ports();
        let eraser = EraseUserIdentity::new(IdentityStores {
            one_time_tokens: Arc::new(FollowedDuringThePass {
                inner: ports.one_time_tokens.clone(),
                reset: harness.accounts.reset_password.clone(),
                link: Mutex::new(Some(link.clone())),
            }),
            ..stores(&harness, &identities)
        });

        eraser.erase_user(&erased(ada.user_id)).await.unwrap();

        assert_eq!(
            ports.credentials.find(ada.user_id).await.unwrap(),
            None,
            "the password it set goes after its link: the last pass leaves none"
        );
        assert_eq!(
            ports
                .one_time_tokens
                .find(&TokenHash::of(&link))
                .await
                .unwrap(),
            None
        );
    }
}
