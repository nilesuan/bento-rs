//! The users module's ports, answered by other modules.

use std::sync::Arc;

use async_trait::async_trait;
use identity_contracts::{ServiceAccountDirectory, SessionsAndLinks, TokenRevocation};
use kernel::AppError;
use users_domain::{OfServiceAccount, ServiceAccounts, UserId, UserSessions};

/// Users' [`UserSessions`], answered by the identity module: a deleted
/// user's sessions end when every access token it signed for them is refused,
/// and those of one with another address as those of one with another
/// password do, with every link in an email that it sent them. An identity
/// provider's tokens are the provider's: behind one, delete the user there
/// first, and correct their address there too.
pub struct IdentityUserSessions {
    tokens: Arc<dyn TokenRevocation>,
    sessions_and_links: Arc<dyn SessionsAndLinks>,
}

impl IdentityUserSessions {
    pub fn new(
        tokens: Arc<dyn TokenRevocation>,
        sessions_and_links: Arc<dyn SessionsAndLinks>,
    ) -> Self {
        Self {
            tokens,
            sessions_and_links,
        }
    }
}

#[async_trait]
impl UserSessions for IdentityUserSessions {
    async fn end_all(&self, id: UserId) -> Result<(), AppError> {
        self.tokens.revoke_user(id.as_uuid()).await
    }

    async fn end_with_links(&self, id: UserId) -> Result<(), AppError> {
        self.sessions_and_links.end_all(id.as_uuid()).await
    }
}

/// Users' [`ServiceAccounts`], answered by the identity module.
pub struct IdentityServiceAccounts {
    accounts: Arc<dyn ServiceAccountDirectory>,
}

impl IdentityServiceAccounts {
    pub fn new(accounts: Arc<dyn ServiceAccountDirectory>) -> Self {
        Self { accounts }
    }
}

#[async_trait]
impl ServiceAccounts for IdentityServiceAccounts {
    async fn with_id(&self, id: UserId) -> Result<OfServiceAccount, AppError> {
        let id = id.as_uuid();
        if self.accounts.service_account_exists(id).await? {
            return Ok(OfServiceAccount::Account);
        }
        if self.accounts.service_account_is_there(id).await? {
            return Ok(OfServiceAccount::BrokenRow);
        }
        let ever = self.accounts.service_accounts_ever_among(&[id]).await?;
        Ok(if ever.is_empty() {
            OfServiceAccount::Nothing
        } else {
            OfServiceAccount::Record
        })
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use identity_application::{
        ServiceAccountDirectoryService, SessionsAndLinksService, TokenRevocationService,
    };
    use identity_domain::{
        OneTimeToken, OneTimeTokenRepository, RefreshToken, RefreshTokenRepository, RevokedTokens,
        SecretToken, ServiceAccount, ServiceAccountRepository, SessionId, TokenPurpose,
        authorization::{self, CREATE_SERVICE_ACCOUNT, DELETE_SERVICE_ACCOUNT},
    };
    use identity_infrastructure::{
        InMemoryCredentialRepository, InMemoryOneTimeTokenRepository,
        InMemoryRefreshTokenRepository, InMemoryRevokedTokens, InMemoryServiceAccountStore,
    };
    use kernel::{Actor, Change, Clock, SystemClock, TimeDelta, testing::FakeJobs};
    use uuid::Uuid;

    use super::*;

    #[tokio::test]
    async fn the_id_of_a_service_account_is_known_also_once_the_account_is_gone() {
        let store = Arc::new(InMemoryServiceAccountStore::default());
        let directory = ServiceAccountDirectoryService::new(store.clone());
        let known = IdentityServiceAccounts::new(Arc::new(directory));
        let now = SystemClock.now();
        let worker = ServiceAccount::create("billing-worker", "", now).unwrap();
        let id = UserId::from_uuid(worker.id());
        let change = |action| {
            let resource = authorization::service_account(worker.id());
            Change::new(&Actor::system(), action, resource, now).principal(worker.id())
        };
        let nothing = known.with_id(id).await.unwrap();
        assert_eq!(nothing, OfServiceAccount::Nothing);

        let created = change(CREATE_SERVICE_ACCOUNT);
        store.insert(&worker, &created).await.unwrap();
        let account = known.with_id(id).await.unwrap();
        assert_eq!(account, OfServiceAccount::Account);

        let deleted = change(DELETE_SERVICE_ACCOUNT);
        assert!(store.delete(worker.id(), &deleted).await.unwrap());
        let record = known.with_id(id).await.unwrap();
        assert_eq!(record, OfServiceAccount::Record);
    }

    /// The directory of a database where somebody changed the row of the one
    /// service account that there is.
    struct Changed(Uuid);

    #[async_trait]
    impl ServiceAccountDirectory for Changed {
        async fn service_account_exists(&self, _: Uuid) -> Result<bool, AppError> {
            Ok(false)
        }

        async fn service_account_is_there(&self, id: Uuid) -> Result<bool, AppError> {
            Ok(id == self.0)
        }

        async fn service_accounts_among(&self, _: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
            Ok(Vec::new())
        }

        async fn service_accounts_ever_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
            Ok(ids.iter().copied().filter(|id| *id == self.0).collect())
        }
    }

    #[tokio::test]
    async fn an_account_whose_row_does_not_count_is_told_from_one_that_does() {
        let id = Uuid::now_v7();
        let known = IdentityServiceAccounts::new(Arc::new(Changed(id)));

        let broken = known.with_id(UserId::from_uuid(id)).await.unwrap();
        assert_eq!(broken, OfServiceAccount::BrokenRow);
        let nothing = known.with_id(UserId::generate()).await.unwrap();
        assert_eq!(nothing, OfServiceAccount::Nothing);
    }

    /// Users' sessions, as identity ends them, and what it keeps of them.
    struct Identity {
        sessions: IdentityUserSessions,
        list: Arc<InMemoryRevokedTokens>,
        links: InMemoryOneTimeTokenRepository,
        refresh: InMemoryRefreshTokenRepository,
    }

    impl Identity {
        fn new() -> Self {
            let list = Arc::new(InMemoryRevokedTokens::default());
            let refresh = InMemoryRefreshTokenRepository::default();
            let credentials = InMemoryCredentialRepository::default();
            let links = InMemoryOneTimeTokenRepository::new(credentials, refresh.clone());
            let tokens = TokenRevocationService::new(list.clone(), Duration::from_secs(30));
            let sessions_and_links = SessionsAndLinksService::new(
                Arc::new(links.clone()),
                list.clone(),
                Arc::new(FakeJobs::new()),
                Arc::new(SystemClock),
            );
            Self {
                sessions: IdentityUserSessions::new(Arc::new(tokens), Arc::new(sessions_and_links)),
                list,
                links,
                refresh,
            }
        }
    }

    #[tokio::test]
    async fn a_deleted_users_sessions_end_on_identitys_list_of_revoked_tokens() {
        let identity = Identity::new();
        let ada = Uuid::now_v7();
        let bob = Uuid::now_v7();

        let ended = identity.sessions.end_all(UserId::from_uuid(ada)).await;
        ended.unwrap();

        let (list, now) = (&identity.list, SystemClock.now());
        let session = Some(SessionId::new());
        assert!(list.is_revoked(ada, session, now).await.unwrap());
        assert!(!list.is_revoked(bob, session, now).await.unwrap());
    }

    #[tokio::test]
    async fn the_sessions_of_a_user_with_another_address_end_with_the_links_they_were_sent() {
        let identity = Identity::new();
        let ada = Uuid::now_v7();
        let (session, now) = (SessionId::new(), SystemClock.now());
        let hash = || SecretToken::generate().hash();
        let token = RefreshToken::issue(hash(), session, ada, now, TimeDelta::days(30));
        identity.refresh.insert(&token).await.unwrap();
        let link = OneTimeToken::issue(hash(), ada, TokenPurpose::ResetPassword, now);
        identity.links.insert(&link).await.unwrap();

        let ended = identity.sessions.end_with_links(UserId::from_uuid(ada));
        ended.await.unwrap();

        let token = identity.refresh.find(token.hash()).await.unwrap();
        assert!(token.unwrap().revoked_at().is_some());
        assert_eq!(identity.links.find(link.hash()).await.unwrap(), None);
        let (list, now) = (&identity.list, SystemClock.now());
        assert!(list.is_revoked(ada, Some(session), now).await.unwrap());
        let later = Some(SessionId::new());
        assert!(
            !list.is_revoked(ada, later, now).await.unwrap(),
            "whoever signs in afterwards has a session"
        );
    }
}
