//! The users module's ports, answered by other modules.

use std::sync::Arc;

use async_trait::async_trait;
use identity_contracts::{ServiceAccountDirectory, TokenRevocation};
use kernel::AppError;
use users_domain::{OfServiceAccount, ServiceAccounts, UserId, UserSessions};

/// Users' [`UserSessions`], answered by the identity module: a user's
/// sessions end when every access token it signed for them is refused. An
/// identity provider's tokens are the provider's: behind one, delete the
/// user there first.
pub struct IdentityUserSessions {
    tokens: Arc<dyn TokenRevocation>,
}

impl IdentityUserSessions {
    pub fn new(tokens: Arc<dyn TokenRevocation>) -> Self {
        Self { tokens }
    }
}

#[async_trait]
impl UserSessions for IdentityUserSessions {
    async fn end_all(&self, id: UserId) -> Result<(), AppError> {
        self.tokens.revoke_user(id.as_uuid()).await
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

    use identity_application::{ServiceAccountDirectoryService, TokenRevocationService};
    use identity_domain::{
        RevokedTokens, ServiceAccount, ServiceAccountRepository, SessionId,
        authorization::{self, CREATE_SERVICE_ACCOUNT, DELETE_SERVICE_ACCOUNT},
    };
    use identity_infrastructure::{InMemoryRevokedTokens, InMemoryServiceAccountStore};
    use kernel::{Actor, Change, Clock, SystemClock};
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

    #[tokio::test]
    async fn a_users_sessions_end_on_identitys_list_of_revoked_tokens() {
        let list = Arc::new(InMemoryRevokedTokens::default());
        let tokens = TokenRevocationService::new(list.clone(), Duration::from_secs(30));
        let sessions = IdentityUserSessions::new(Arc::new(tokens));
        let ada = Uuid::now_v7();
        let bob = Uuid::now_v7();

        sessions.end_all(UserId::from_uuid(ada)).await.unwrap();

        let now = SystemClock.now();
        let session = Some(SessionId::new());
        assert!(list.is_revoked(ada, session, now).await.unwrap());
        assert!(!list.is_revoked(bob, session, now).await.unwrap());
    }
}
