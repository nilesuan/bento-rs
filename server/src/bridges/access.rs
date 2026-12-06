//! The access module's ports, answered by other modules.

use std::sync::Arc;

use access_domain::{KnownPrincipals, Principal};
use async_trait::async_trait;
use identity_contracts::ServiceAccountDirectory;
use kernel::AppError;
use users_contracts::UserDirectory;
use uuid::Uuid;

/// Access's [`KnownPrincipals`], answered by the users module, whose users
/// are principals, and the identity module, whose service accounts are:
/// roles, groups and policies can be given to both.
pub struct UsersAndServiceAccounts {
    users: Arc<dyn UserDirectory>,
    service_accounts: Arc<dyn ServiceAccountDirectory>,
}

impl UsersAndServiceAccounts {
    pub fn new(
        users: Arc<dyn UserDirectory>,
        service_accounts: Arc<dyn ServiceAccountDirectory>,
    ) -> Self {
        Self {
            users,
            service_accounts,
        }
    }
}

#[async_trait]
impl KnownPrincipals for UsersAndServiceAccounts {
    async fn find(&self, id: Uuid) -> Result<Option<Principal>, AppError> {
        if self.users.find_user(id).await?.is_some() {
            return Ok(Some(Principal::User(id)));
        }
        let service_account = self.service_accounts.service_account_exists(id).await?;
        Ok(service_account.then_some(Principal::ServiceAccount(id)))
    }
}

#[cfg(test)]
mod tests {
    use identity_application::ServiceAccountDirectoryService;
    use identity_domain::{ServiceAccount, ServiceAccountRepository};
    use identity_infrastructure::InMemoryServiceAccountStore;
    use kernel::{Action, Actor, Change, Clock, SystemClock};

    use super::*;
    use crate::bridges::testing::Users;

    #[tokio::test]
    async fn users_and_service_accounts_are_principals() {
        let users = Users::default();
        let store = InMemoryServiceAccountStore::default();
        let known = UsersAndServiceAccounts::new(
            users.directory.clone(),
            Arc::new(ServiceAccountDirectoryService::new(Arc::new(store.clone()))),
        );
        let ada = users.sign_up("ada@example.com").await;
        let worker = ServiceAccount::create("billing-worker", "", SystemClock.now()).unwrap();
        let created = Change::new(
            &Actor::system(),
            Action::new("identity:CreateServiceAccount"),
            "urn:bento::identity:service-account/*",
            SystemClock.now(),
        );
        ServiceAccountRepository::insert(&store, &worker, &created)
            .await
            .unwrap();

        assert_eq!(known.find(ada).await.unwrap(), Some(Principal::User(ada)));
        assert_eq!(
            known.find(worker.id()).await.unwrap(),
            Some(Principal::ServiceAccount(worker.id()))
        );
        assert_eq!(known.find(Uuid::now_v7()).await.unwrap(), None);
    }
}
