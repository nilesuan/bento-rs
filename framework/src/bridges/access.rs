//! The access module's ports, answered by other modules.

use std::{collections::BTreeSet, sync::Arc};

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

    async fn find_all(&self, ids: &[Uuid]) -> Result<Vec<Principal>, AppError> {
        let users = self.users.users_among(ids).await?;
        // Of all, whether a user has the id or not: whoever can write to the
        // users' table can add one there with the id of a service account.
        // They can change or delete that one's row as well, so of a user it
        // is asked whether a service account ever had the id.
        let (now, ever) = tokio::try_join!(
            self.service_accounts.service_accounts_among(ids),
            self.service_accounts.service_accounts_ever_among(&users),
        )?;
        let service_accounts: BTreeSet<Uuid> = now.into_iter().chain(ever).collect();
        let users = users.into_iter().map(Principal::User);
        let service_accounts = service_accounts.into_iter().map(Principal::ServiceAccount);
        Ok(users.chain(service_accounts).collect())
    }
}

#[cfg(test)]
mod tests {
    use identity_application::ServiceAccountDirectoryService;
    use identity_domain::{ServiceAccount, ServiceAccountRepository, authorization};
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
        let about = |action: Action| {
            let resource = authorization::service_account(worker.id());
            let change = Change::new(&Actor::system(), action, resource, SystemClock.now());
            change.principal(worker.id())
        };
        let created = about(authorization::CREATE_SERVICE_ACCOUNT);
        ServiceAccountRepository::insert(&store, &worker, &created)
            .await
            .unwrap();

        assert_eq!(known.find(ada).await.unwrap(), Some(Principal::User(ada)));
        assert_eq!(
            known.find(worker.id()).await.unwrap(),
            Some(Principal::ServiceAccount(worker.id()))
        );
        assert_eq!(known.find(Uuid::now_v7()).await.unwrap(), None);
        let many = [worker.id(), Uuid::now_v7(), ada];
        assert_eq!(
            known.find_all(&many).await.unwrap(),
            [Principal::User(ada), Principal::ServiceAccount(worker.id())]
        );

        // As somebody would add one with SQL.
        users
            .registry
            .register_user_with_id(worker.id(), "mallory@example.com", "Mallory")
            .await
            .unwrap();
        let both = [
            Principal::User(worker.id()),
            Principal::ServiceAccount(worker.id()),
        ];
        assert_eq!(known.find_all(&[worker.id()]).await.unwrap(), both);

        // Nor is it hidden once the service account is gone: a record says that
        // it was made.
        let deleted = about(authorization::DELETE_SERVICE_ACCOUNT);
        assert!(store.delete(worker.id(), &deleted).await.unwrap());
        assert_eq!(known.find_all(&[worker.id()]).await.unwrap(), both);
    }
}
