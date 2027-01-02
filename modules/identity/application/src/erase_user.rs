use std::{fmt, sync::Arc, time::Duration};

use async_trait::async_trait;
use identity_domain::{
    ConnectedAppRepository, CredentialRepository, ExternalIdentityRepository,
    OneTimeTokenRepository, RefreshTokenRepository, RevokedTokens,
};
use kernel::{AppError, ErasedUser, TimeDelta, UserEraser};

use crate::sessions::deleted_principal_revocation;

/// Every store in which the identity module keeps something about a user,
/// whoever keeps the accounts: a project that moved from passwords to an
/// identity provider, or back, still holds what the other kept. `framework`
/// builds it from the same adapters as the use cases.
#[derive(Clone)]
pub struct IdentityStores {
    pub credentials: Arc<dyn CredentialRepository>,
    pub refresh_tokens: Arc<dyn RefreshTokenRepository>,
    pub connected_apps: Arc<dyn ConnectedAppRepository>,
    pub one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    pub external_identities: Arc<dyn ExternalIdentityRepository>,
    pub revoked_tokens: Arc<dyn RevokedTokens>,
}

/// The identity module's [`UserEraser`]: stops a deleted user's access
/// tokens, then deletes their sessions, the apps that they connected, the
/// tokens of their email links, their password and the links to their
/// identity at a provider. It runs
/// first, so that their tokens are refused before the rest is erased, even
/// where the request that deleted them could not stop them (ADR 0042,
/// ADR 0074).
///
/// Every step runs, even after one fails; then the pass fails, naming the
/// steps that failed, and the job takes every step again. So a list of
/// revoked tokens that does not answer, or refuses its script, as a Redis
/// server whose ACL changed under a running worker may, still lets the
/// rest go: the user's tokens are then refused only once the list answers
/// again.
///
/// A request, or a job that sends a reset link, that was past its check of
/// the account when the user was deleted may still save a session or an
/// email link afterwards, and a link saved so may set a password. The
/// erasure's last pass, once they have ended, deletes them. The tokens of links go before the
/// passwords, so that a reset that runs while this does either finds its
/// link gone or sets a password that is then deleted. A change of password
/// replaces one that is still there, or saves nothing: it brings none back.
///
/// The access tokens stopped already, as the user was deleted
/// ([`TokenRevocationService`](crate::TokenRevocationService)), unless the
/// list of revoked tokens could not answer then. Each pass lists the user
/// again, for as long (ADR 0074): their tokens name them, and are refused
/// until they expire, including the one that a refresh past its check of
/// the account may still issue. Behind an identity provider, the provider
/// keeps the account: a token it issues makes the account here again, so
/// delete the user there first.
#[derive(Clone)]
pub struct EraseUserIdentity {
    stores: IdentityStores,
    /// How long the user stays on the list of revoked tokens.
    revocation: TimeDelta,
}

impl EraseUserIdentity {
    /// `request_timeout` is the longest a request may run
    /// (`APP_REQUEST_TIMEOUT_SECS`). Each pass lists the user for as long
    /// as the request that deleted them did: long enough that the entry
    /// alone refuses a token that a refresh past its check of the account
    /// issues until it has expired, however late the next pass runs. A pass
    /// on a worker whose timeout is longer lists them for longer, and no
    /// later listing shortens that (ADR 0074).
    pub fn new(stores: IdentityStores, request_timeout: Duration) -> Self {
        Self {
            stores,
            revocation: deleted_principal_revocation(request_timeout),
        }
    }
}

/// The steps of a pass that failed, as its error names them: what each
/// step does, never what a store answered, which may quote what it holds.
struct Unerased(Vec<&'static str>);

impl fmt::Display for Unerased {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "failed for the deleted user: {}; the next try takes every step again",
            self.0.join(", ")
        )
    }
}

#[async_trait]
impl UserEraser for EraseUserIdentity {
    async fn erase_user(&self, user: &ErasedUser) -> Result<(), AppError> {
        let stores = &self.stores;
        let mut failed = Vec::new();
        let mut note = |step: &'static str, done: Result<(), AppError>| {
            if let Err(err) = done {
                tracing::warn!(
                    user.id = %user.id,
                    step,
                    error = ?err,
                    "could not erase part of what identity kept about a deleted user; \
                     the job tries again"
                );
                failed.push(step);
            }
        };
        // Every step, even after one fails, so that a store that does not
        // answer holds up no other, as the job does across modules: a list
        // that refuses its script still lets the rest go. The list first,
        // so that the user's tokens stop as early as they can.
        note(
            "listing their tokens as revoked",
            stores
                .revoked_tokens
                .revoke_principal(user.id, self.revocation)
                .await,
        );
        note(
            "deleting their sessions",
            stores.refresh_tokens.delete_all(user.id).await,
        );
        // An app's tokens went with the sessions: this is what is known of
        // the app.
        note(
            "deleting their connected apps",
            stores.connected_apps.delete_all(user.id).await,
        );
        note(
            "deleting their email links",
            stores.one_time_tokens.delete_all(user.id).await,
        );
        note(
            "deleting their password",
            stores.credentials.delete(user.id).await,
        );
        note(
            "unlinking their provider identities",
            stores.external_identities.unlink_all(user.id).await,
        );
        if failed.is_empty() {
            Ok(())
        } else {
            Err(AppError::internal(Unerased(failed).to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use identity_domain::{
        Account, Credential, ExternalIdentityRepository, OneTimeToken, Password, PasswordChange,
        PasswordHash, PasswordHasher, RefreshToken, SessionId, TokenHash, TokenPurpose,
        UserAccounts, jobs::SEND_PASSWORD_RESET,
    };
    use identity_infrastructure::InMemoryExternalIdentityRepository;
    use kernel::{Actor, ErrorKind, JobHandler, Timestamp};
    use uuid::Uuid;

    use super::*;
    use crate::{
        AccountUseCases, IdentityPorts, MAX_ACCESS_TOKEN_TTL, ResetPassword, ResetPasswordInput,
        SendPasswordReset, SessionSettings, SignIn, SignInInput,
        links::issue_link_token,
        testing::{
            Accounts, HASH_WITH_OTHER_SETTINGS, Harness, InterruptedPasswords, NotedRevocations,
            PASSWORD, REQUEST_TIMEOUT, RefusingWrites, UnreachableRevokedTokens, provider_claims,
        },
    };

    fn stores(
        harness: &Harness,
        identities: &Arc<InMemoryExternalIdentityRepository>,
    ) -> IdentityStores {
        let ports = harness.ports();
        IdentityStores {
            credentials: ports.credentials,
            refresh_tokens: ports.refresh_tokens,
            connected_apps: ports.connected_apps,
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
            deleted_by: kernel::Author::System,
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
        let app = harness.connected("ada@example.com").await;
        let bobs_app = harness.connected("bob@example.com").await;
        let eraser = EraseUserIdentity::new(stores(&harness, &identities), REQUEST_TIMEOUT);
        let ports = harness.ports();
        let find_app = async |access_token| {
            let id = SessionId::from_uuid(harness.session_of(access_token));
            ports.connected_apps.find(id).await.unwrap()
        };
        assert!(find_app(&app.access_token).await.is_some());

        eraser.erase_user(&erased(ada.user_id)).await.unwrap();
        eraser.erase_user(&erased(ada.user_id)).await.unwrap();

        assert!(!harness.works(&ada.access_token).await, "refused at once");
        assert!(!harness.opens(&app.access_token).await);
        assert_eq!(find_app(&app.access_token).await, None);
        assert_eq!(
            harness.refusal_of(&app.refresh_token).await,
            "identity.invalid_grant"
        );
        assert!(harness.opens(&bobs_app.access_token).await);
        assert!(find_app(&bobs_app.access_token).await.is_some());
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
    async fn erases_the_rest_while_the_list_of_revoked_tokens_refuses_and_fails_to_be_tried_again()
    {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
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
        let ports = harness.ports();
        let refusing = EraseUserIdentity::new(
            IdentityStores {
                revoked_tokens: Arc::new(RefusingWrites(ports.revoked_tokens.clone())),
                ..stores(&harness, &identities)
            },
            REQUEST_TIMEOUT,
        );

        let err = refusing.erase_user(&erased(ada.user_id)).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert_eq!(
            ports.credentials.find(ada.user_id).await.unwrap(),
            None,
            "her password goes all the same"
        );
        assert_eq!(
            ports
                .refresh_tokens
                .find(&TokenHash::of(&ada.refresh_token))
                .await
                .unwrap(),
            None,
            "and her sessions"
        );
        assert_eq!(
            ports
                .one_time_tokens
                .find(&TokenHash::of(&link))
                .await
                .unwrap(),
            None,
            "and her email links"
        );
        assert_eq!(
            identities.find(&at_the_provider).await.unwrap(),
            None,
            "and her link to the provider"
        );
        assert!(
            harness.works(&ada.access_token).await,
            "her access token works until the list answers"
        );
        let failed = std::error::Error::source(&err)
            .expect("what failed")
            .to_string();
        assert!(
            failed.contains("listing their tokens as revoked"),
            "{failed}"
        );
        assert!(
            !failed.contains("NOPERM"),
            "not what a store said: {failed}"
        );

        // The next try, once the list answers again.
        EraseUserIdentity::new(stores(&harness, &identities), REQUEST_TIMEOUT)
            .erase_user(&erased(ada.user_id))
            .await
            .unwrap();

        assert!(
            !harness.works(&ada.access_token).await,
            "refused from now on"
        );
    }

    #[tokio::test]
    async fn a_store_that_fails_holds_up_none_of_the_others() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let ports = harness.ports();
        let eraser = EraseUserIdentity::new(
            IdentityStores {
                revoked_tokens: Arc::new(UnreachableRevokedTokens),
                credentials: Arc::new(CredentialsDown),
                ..stores(&harness, &identities)
            },
            REQUEST_TIMEOUT,
        );

        let err = eraser.erase_user(&erased(ada.user_id)).await.unwrap_err();

        assert_eq!(
            ports
                .refresh_tokens
                .find(&TokenHash::of(&ada.refresh_token))
                .await
                .unwrap(),
            None,
            "the steps between them ran"
        );
        let failed = std::error::Error::source(&err)
            .expect("what failed")
            .to_string();
        assert!(
            failed.contains("listing their tokens as revoked")
                && failed.contains("deleting their password"),
            "every step that failed: {failed}"
        );
    }

    /// Passwords whose store does not answer.
    struct CredentialsDown;

    #[async_trait]
    impl CredentialRepository for CredentialsDown {
        async fn find(&self, _: Uuid) -> Result<Option<Credential>, AppError> {
            Err(AppError::internal("the identity database does not answer"))
        }

        async fn verify_email(&self, _: Uuid, _: Timestamp) -> Result<(), AppError> {
            Err(AppError::internal("the identity database does not answer"))
        }

        async fn insert(&self, _: &Credential) -> Result<bool, AppError> {
            Err(AppError::internal("the identity database does not answer"))
        }

        async fn replace_password_hash(
            &self,
            _: Uuid,
            _: &PasswordHash,
            _: PasswordHash,
            _: Timestamp,
        ) -> Result<bool, AppError> {
            Err(AppError::internal("the identity database does not answer"))
        }

        async fn delete(&self, _: Uuid) -> Result<(), AppError> {
            Err(AppError::internal("the identity database does not answer"))
        }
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

        async fn verify_email(&self, user_id: Uuid, at: Timestamp) -> Result<(), AppError> {
            self.inner.verify_email(user_id, at).await
        }

        async fn insert(&self, credential: &Credential) -> Result<bool, AppError> {
            self.inner.insert(credential).await
        }

        async fn replace_password_hash(
            &self,
            user_id: Uuid,
            current: &PasswordHash,
            new: PasswordHash,
            at: Timestamp,
        ) -> Result<bool, AppError> {
            self.inner
                .replace_password_hash(user_id, current, new, at)
                .await
        }

        async fn delete(&self, user_id: Uuid) -> Result<(), AppError> {
            self.inner.delete(user_id).await
        }
    }

    /// Accounts that, once found, are deleted before the job that found one
    /// goes on, as the one that sends a reset link may be.
    struct FoundThenDeleted(DeletedMeanwhile);

    #[async_trait]
    impl UserAccounts for FoundThenDeleted {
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
            let found = self.0.users.find(id).await?;
            if found.is_some() {
                self.0.delete(id).await?;
            }
            Ok(found)
        }

        async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
            self.0.users.is_there(id).await
        }

        async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
            self.0.users.find_by_email(email).await
        }
    }

    fn meanwhile(harness: &Harness) -> DeletedMeanwhile {
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        DeletedMeanwhile {
            users: harness.users.clone(),
            eraser: EraseUserIdentity::new(stores(harness, &identities), REQUEST_TIMEOUT),
        }
    }

    #[tokio::test]
    async fn a_second_run_deletes_the_session_that_a_refresh_saved_after_the_first() {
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
            &harness.limits(),
        )
        .refresh_session;

        // Past its check of her account when she is deleted, and the
        // erasure's first pass runs.
        let late = refresh.execute(&ada.refresh_token).await.unwrap();
        let saved = TokenHash::of(&late.refresh_token);
        assert!(
            ports.refresh_tokens.find(&saved).await.unwrap().is_some(),
            "saved after the first pass"
        );
        assert!(
            !harness.works(&late.access_token).await,
            "refused all the same"
        );

        meanwhile
            .eraser
            .erase_user(&erased(ada.user_id))
            .await
            .unwrap();

        assert_eq!(ports.refresh_tokens.find(&saved).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_token_that_a_refresh_under_way_issues_is_refused_until_it_expires() {
        // Two minutes: longer than the minute the list keeps past a token's
        // longest life.
        let request_timeout = Duration::from_secs(120);
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let ports = harness.ports();
        let revocations = Arc::new(NotedRevocations::new(ports.revoked_tokens.clone()));
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let meanwhile = DeletedMeanwhile {
            users: harness.users.clone(),
            eraser: EraseUserIdentity::new(
                IdentityStores {
                    revoked_tokens: revocations.clone(),
                    ..stores(&harness, &identities)
                },
                request_timeout,
            ),
        };
        // Past its check of her account when she is deleted, at the
        // harness's time, and the first pass runs, it issues its token as
        // late as a request may, to live as long as a token may.
        let refresh = AccountUseCases::new(
            &IdentityPorts {
                credentials: Arc::new(CredentialsReadLate {
                    inner: ports.credentials.clone(),
                    meanwhile,
                }),
                clock: Arc::new(kernel::FixedClock(
                    harness.now() + TimeDelta::from_std(request_timeout).unwrap(),
                )),
                ..ports.clone()
            },
            SessionSettings {
                access_token_ttl: MAX_ACCESS_TOKEN_TTL,
                ..SessionSettings::default()
            },
            &harness.limits(),
        )
        .refresh_session;

        let late = refresh.execute(&ada.refresh_token).await.unwrap();

        let expires = ports
            .access_tokens
            .read(&late.access_token)
            .expect("a token the server signed")
            .expires_at;
        let noted = revocations.principals();
        let [(principal, kept_for)] = noted[..] else {
            panic!("one revocation, the first pass's: {noted:?}");
        };
        assert_eq!(principal, ada.user_id);
        let kept_until = harness.now() + kept_for;
        assert!(
            kept_until > expires,
            "the first pass's entry alone refuses the token until it has expired, \
             however late the last pass runs: kept until {kept_until}, expires at {expires}"
        );
    }

    #[tokio::test]
    async fn a_second_run_deletes_the_reset_link_saved_after_the_first_and_the_password_it_set() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let meanwhile = meanwhile(&harness);
        let ports = harness.ports();
        let sends = SendPasswordReset::new(&IdentityPorts {
            accounts: Arc::new(FoundThenDeleted(meanwhile.clone())),
            ..ports.clone()
        });
        harness
            .accounts
            .request_password_reset
            .execute(&Actor::anonymous(), "ada@example.com")
            .await
            .unwrap();
        let [job] = &harness.queued(SEND_PASSWORD_RESET)[..] else {
            panic!("one job for the one request");
        };

        // The job is past its check of her account when she is deleted, and
        // the erasure's first pass runs: it saves a link, and finds nobody to
        // send it to. A job of the release before sends the one that it saves
        // then, and the link is followed.
        sends.handle(job).await.unwrap();
        assert_eq!(harness.mailer.count("reset-password"), 0);
        let link = issue_link_token(
            &*ports.one_time_tokens,
            &*ports.clock,
            ada.user_id,
            TokenPurpose::ResetPassword,
        );
        let link = link.await.unwrap().expose().to_owned();
        harness
            .accounts
            .reset_password
            .execute(ResetPasswordInput {
                token: link.clone(),
                password: "a brand new passphrase".to_owned(),
            })
            .await
            .unwrap();
        assert!(
            ports.credentials.find(ada.user_id).await.unwrap().is_some(),
            "a password for an account that is gone"
        );
        assert!(
            harness
                .sign_in("ada@example.com", "a brand new passphrase")
                .await
                .is_err(),
            "which signs no one in"
        );

        meanwhile
            .eraser
            .erase_user(&erased(ada.user_id))
            .await
            .unwrap();

        assert_eq!(ports.credentials.find(ada.user_id).await.unwrap(), None);
        assert_eq!(
            ports
                .one_time_tokens
                .find(&TokenHash::of(&link))
                .await
                .unwrap(),
            None
        );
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

        async fn mark_used(&self, hash: &TokenHash, at: Timestamp) -> Result<bool, AppError> {
            self.inner.mark_used(hash, at).await
        }

        async fn claim_for_reset(
            &self,
            hash: &TokenHash,
            at: Timestamp,
        ) -> Result<Option<Uuid>, AppError> {
            self.inner.claim_for_reset(hash, at).await
        }

        async fn complete_reset(
            &self,
            hash: &TokenHash,
            user_id: Uuid,
            password: PasswordHash,
            at: Timestamp,
            issued_since: Timestamp,
        ) -> Result<Option<Vec<SessionId>>, AppError> {
            self.inner
                .complete_reset(hash, user_id, password, at, issued_since)
                .await
        }

        async fn change_password(
            &self,
            asking: SessionId,
            current: &PasswordHash,
            new: PasswordHash,
            first: &RefreshToken,
            issued_since: Timestamp,
        ) -> Result<PasswordChange, AppError> {
            self.inner
                .change_password(asking, current, new, first, issued_since)
                .await
        }

        async fn delete_all_and_end_sessions(
            &self,
            user_id: Uuid,
            at: Timestamp,
            issued_since: Timestamp,
        ) -> Result<Vec<SessionId>, AppError> {
            self.inner
                .delete_all_and_end_sessions(user_id, at, issued_since)
                .await
        }

        async fn invalidate_all(
            &self,
            user_id: Uuid,
            purpose: TokenPurpose,
            at: Timestamp,
        ) -> Result<(), AppError> {
            self.inner.invalidate_all(user_id, purpose, at).await
        }

        async fn delete_all(&self, user_id: Uuid) -> Result<(), AppError> {
            let link = self.link.lock().unwrap().take();
            if let Some(token) = link {
                self.reset
                    .execute(ResetPasswordInput {
                        token,
                        password: "a brand new passphrase".to_owned(),
                    })
                    .await?;
            }
            self.inner.delete_all(user_id).await
        }

        async fn delete_expired(&self, before: Timestamp, limit: u32) -> Result<u64, AppError> {
            self.inner.delete_expired(before, limit).await
        }
    }

    #[tokio::test]
    async fn a_reset_that_ends_while_a_pass_runs_leaves_no_password() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        harness.ask_for_a_reset("ada@example.com").await;
        let link = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .expect("a reset link");
        harness.users.remove(ada.user_id);
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let ports = harness.ports();
        let eraser = EraseUserIdentity::new(
            IdentityStores {
                one_time_tokens: Arc::new(FollowedDuringThePass {
                    inner: ports.one_time_tokens.clone(),
                    reset: harness.accounts.reset_password.clone(),
                    link: Mutex::new(Some(link.clone())),
                }),
                ..stores(&harness, &identities)
            },
            REQUEST_TIMEOUT,
        );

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

    /// A hasher that, once it has started, waits while an erasure's pass
    /// runs for `user`, as a reset's hash may wait for a slot and then take
    /// tens of milliseconds, and checks that the pass left no password,
    /// before it hashes.
    struct ErasedWhileHashing {
        inner: Arc<dyn PasswordHasher>,
        eraser: EraseUserIdentity,
        credentials: Arc<dyn CredentialRepository>,
        user: Uuid,
    }

    #[async_trait]
    impl PasswordHasher for ErasedWhileHashing {
        async fn hash(&self, password: &Password) -> Result<PasswordHash, AppError> {
            self.eraser.erase_user(&erased(self.user)).await?;
            assert_eq!(
                self.credentials.find(self.user).await?,
                None,
                "the pass deleted her password"
            );
            self.inner.hash(password).await
        }

        async fn verify(&self, _: &str, _: &PasswordHash) -> Result<bool, AppError> {
            unreachable!("a reset only hashes")
        }

        fn needs_rehash(&self, _: &PasswordHash) -> bool {
            unreachable!("a reset only hashes")
        }

        async fn try_hash(&self, _: &Password) -> Result<Option<PasswordHash>, AppError> {
            unreachable!("a reset waits for its hash")
        }

        async fn verify_decoy(&self, _: &str) -> Result<(), AppError> {
            unreachable!("a reset only hashes")
        }
    }

    #[tokio::test]
    async fn a_reset_whose_hash_spans_a_pass_sets_no_password() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        harness.ask_for_a_reset("ada@example.com").await;
        let link = harness
            .mailer
            .last_link("reset-password", "ada@example.com")
            .expect("a reset link");
        harness.users.remove(ada.user_id);
        let identities = Arc::new(InMemoryExternalIdentityRepository::default());
        let ports = harness.ports();
        let reset = ResetPassword::new(
            &IdentityPorts {
                passwords: Arc::new(ErasedWhileHashing {
                    inner: ports.passwords.clone(),
                    eraser: EraseUserIdentity::new(stores(&harness, &identities), REQUEST_TIMEOUT),
                    credentials: ports.credentials.clone(),
                    user: ada.user_id,
                }),
                ..ports.clone()
            },
            &harness.limits(),
        );

        // The link is claimed, then the pass runs while the new password is
        // hashed: it deletes her links, then her password.
        let refused = reset
            .execute(ResetPasswordInput {
                token: link.clone(),
                // Built from the run's random link: no hard-coded password.
                password: format!("new password for {link}"),
            })
            .await
            .unwrap_err();

        assert_eq!(
            refused.code(),
            "identity.invalid_link",
            "its link is gone, so it writes nothing"
        );
        assert_eq!(
            ports.credentials.find(ada.user_id).await.unwrap(),
            None,
            "no password is written back for an account that is gone"
        );
    }

    /// A sign-in finds the hash of her password made with other settings.
    /// Once it has issued her session, her account goes and the pass runs,
    /// while it hashes the password again.
    #[tokio::test]
    async fn a_sign_in_that_hashes_again_while_a_pass_runs_leaves_no_password() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await.user_id;
        harness
            .put_password_hash(ada, HASH_WITH_OTHER_SETTINGS)
            .await;
        let ports = harness.ports();
        let deletion = meanwhile(&harness);
        let sign_in = SignIn::new(
            &IdentityPorts {
                passwords: InterruptedPasswords::at(2, ports.passwords.clone(), async move {
                    deletion.delete(ada).await.unwrap();
                }),
                ..ports.clone()
            },
            SessionSettings::default(),
            &harness.limits(),
        );

        let late = sign_in
            .execute(
                &Actor::anonymous(),
                SignInInput {
                    email: "ada@example.com".to_owned(),
                    password: PASSWORD.to_owned(),
                },
            )
            .await
            .unwrap();

        assert_eq!(
            harness.password_hash(ada).await,
            None,
            "the new hash is not written back for an account that is gone"
        );
        assert!(!harness.works(&late.access_token).await, "refused at once");
        assert_eq!(
            ports
                .refresh_tokens
                .find(&TokenHash::of(&late.refresh_token))
                .await
                .unwrap(),
            None,
            "and her session is gone"
        );
    }
}
