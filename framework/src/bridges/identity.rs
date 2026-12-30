//! The identity module's ports, answered by other modules.

use std::sync::Arc;

use access_contracts::AccessGrants;
use async_trait::async_trait;
use identity_domain::{Account, EmailOutbox, OutgoingEmail, PrincipalGrants, UserAccounts};
use kernel::{AppError, Change};
use notifications_contracts::{EmailMessage, Notifier};
use users_contracts::{UserDirectory, UserRegistry, UserSummary};
use uuid::Uuid;

/// Identity's [`UserAccounts`], answered by the users module: the people
/// who sign in are its users. Its errors reach callers as they are, so
/// signing up with a taken email is `users.email_taken`.
pub struct UsersAccounts {
    directory: Arc<dyn UserDirectory>,
    registry: Arc<dyn UserRegistry>,
}

impl UsersAccounts {
    pub fn new(directory: Arc<dyn UserDirectory>, registry: Arc<dyn UserRegistry>) -> Self {
        Self {
            directory,
            registry,
        }
    }
}

fn account(user: UserSummary) -> Account {
    Account {
        id: user.id,
        email: user.email,
        name: user.name,
    }
}

#[async_trait]
impl UserAccounts for UsersAccounts {
    async fn register(&self, email: &str, name: &str) -> Result<Account, AppError> {
        self.registry.register_user(email, name).await.map(account)
    }

    async fn register_with_id(
        &self,
        id: Uuid,
        email: &str,
        name: &str,
    ) -> Result<Account, AppError> {
        self.registry
            .register_user_with_id(id, email, name)
            .await
            .map(account)
    }

    async fn find(&self, id: Uuid) -> Result<Option<Account>, AppError> {
        Ok(self.directory.find_user(id).await?.map(account))
    }

    async fn is_there(&self, id: Uuid) -> Result<bool, AppError> {
        Ok(!self.directory.users_among(&[id]).await?.is_empty())
    }

    async fn find_by_email(&self, email: &str) -> Result<Option<Account>, AppError> {
        Ok(self.directory.find_user_by_email(email).await?.map(account))
    }
}

/// Identity's [`EmailOutbox`], answered by the notifications module: an
/// email is queued in its outbox, and its worker delivers it.
pub struct NotificationsEmailOutbox {
    notifier: Arc<dyn Notifier>,
}

impl NotificationsEmailOutbox {
    pub fn new(notifier: Arc<dyn Notifier>) -> Self {
        Self { notifier }
    }
}

#[async_trait]
impl EmailOutbox for NotificationsEmailOutbox {
    async fn send(&self, email: OutgoingEmail) -> Result<(), AppError> {
        self.notifier
            .send_email(EmailMessage {
                account_id: Some(email.account_id),
                to: email.to,
                subject: email.subject,
                body: email.body,
            })
            .await
    }
}

/// Identity's [`PrincipalGrants`], answered by the access module: a
/// deleted service account loses the roles, groups and policies it was
/// given there, and access records it with identity's record of who
/// deleted it.
pub struct AccessPrincipalGrants {
    grants: Arc<dyn AccessGrants>,
}

impl AccessPrincipalGrants {
    pub fn new(grants: Arc<dyn AccessGrants>) -> Self {
        Self { grants }
    }
}

#[async_trait]
impl PrincipalGrants for AccessPrincipalGrants {
    async fn forget(&self, id: Uuid, change: &Change) -> Result<(), AppError> {
        self.grants.forget_principal(id, change).await
    }
}

#[cfg(test)]
mod tests {
    use kernel::{SystemClock, testing::FakeJobs};
    use notifications_application::{NotifierService, QueueEmail};
    use notifications_domain::{Message, NotificationStatus};
    use notifications_infrastructure::InMemoryNotificationRepository;

    use super::*;
    use crate::bridges::testing::Users;

    #[tokio::test]
    async fn accounts_are_the_users_modules_users() {
        let users = Users::default();
        let accounts = UsersAccounts::new(users.directory.clone(), users.registry.clone());

        let ada = accounts
            .register("ada@example.com", "Ada Lovelace")
            .await
            .unwrap();

        assert_eq!(ada.email, "ada@example.com");
        assert_eq!(ada.name, "Ada Lovelace");
        assert_eq!(accounts.find(ada.id).await.unwrap(), Some(ada.clone()));
        assert_eq!(
            accounts.find_by_email("ADA@example.com").await.unwrap(),
            Some(ada)
        );
        assert_eq!(accounts.find(Uuid::now_v7()).await.unwrap(), None);
        assert_eq!(
            accounts.find_by_email("bob@example.com").await.unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn the_users_modules_errors_reach_callers_as_they_are() {
        let users = Users::default();
        let accounts = UsersAccounts::new(users.directory.clone(), users.registry.clone());
        users.sign_up("ada@example.com").await;

        let taken = accounts
            .register("ada@example.com", "Ada")
            .await
            .unwrap_err();
        let invalid = accounts.register("not an email", "Ada").await.unwrap_err();

        assert_eq!(taken.code(), "users.email_taken");
        assert_eq!(invalid.code(), "users.invalid_email");
    }

    #[tokio::test]
    async fn an_account_made_under_an_id_is_made_once() {
        let users = Users::default();
        let accounts = UsersAccounts::new(users.directory.clone(), users.registry.clone());
        let id = Uuid::now_v7();

        let ada = accounts
            .register_with_id(id, "ada@example.com", "Ada Lovelace")
            .await
            .unwrap();
        let again = accounts
            .register_with_id(id, "ada@example.com", "Ada Lovelace")
            .await
            .unwrap();
        let taken = accounts
            .register_with_id(Uuid::now_v7(), "ada@example.com", "Ada")
            .await
            .unwrap_err();

        assert_eq!(ada.id, id);
        assert_eq!(again, ada);
        assert_eq!(accounts.find(id).await.unwrap(), Some(ada));
        assert_eq!(taken.code(), "users.email_taken");
    }

    #[tokio::test]
    async fn an_email_is_queued_as_identity_wrote_it() {
        let notifications = Arc::new(InMemoryNotificationRepository::default());
        let queue_email = QueueEmail::new(
            notifications.clone(),
            Arc::new(FakeJobs::new()),
            Arc::new(SystemClock),
        );
        let outbox = NotificationsEmailOutbox::new(Arc::new(NotifierService::new(queue_email)));
        let ada = Uuid::now_v7();

        outbox
            .send(OutgoingEmail {
                account_id: ada,
                to: "ada@example.com".to_owned(),
                subject: "Confirm your email address".to_owned(),
                body: "Hi Ada".to_owned(),
            })
            .await
            .unwrap();

        let queued = notifications.all();
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].status(), NotificationStatus::Pending);
        assert_eq!(queued[0].account_id(), Some(ada), "the account it is about");
        let Message::Email(email) = queued[0].message();
        assert_eq!(email.to().as_str(), "ada@example.com");
        assert_eq!(email.subject().as_str(), "Confirm your email address");
        assert_eq!(email.body(), "Hi Ada");
    }

    #[tokio::test]
    async fn a_forgotten_service_account_loses_its_roles_and_access_records_it() {
        use access_application::AccessGrantsService;
        use access_domain::{ChangeLog, Role, RoleName, RoleRepository};
        use access_infrastructure::InMemoryAccessStore;
        use kernel::{Action, Actor, ChangeFilter, Clock, PageRequest, SystemClock};

        let store = InMemoryAccessStore::default();
        let support = RoleName::parse("support").unwrap();
        let change = |action| {
            Change::new(
                &Actor::system(),
                Action::new(action),
                "urn:bento::access:role/support",
                SystemClock.now(),
            )
        };
        RoleRepository::save(
            &store,
            &Role::create(support.clone(), "").unwrap(),
            &change("access:PutRole"),
        )
        .await
        .unwrap();
        let (gone, kept) = (Uuid::now_v7(), Uuid::now_v7());
        for id in [gone, kept] {
            store
                .assign(id, &support, &change("access:AssignRole"))
                .await
                .unwrap();
        }
        let grants = AccessPrincipalGrants::new(Arc::new(AccessGrantsService::new(
            Arc::new(store.clone()),
            Arc::new(SystemClock),
        )));
        let deleted = Change::new(
            &Actor::user(Uuid::now_v7()),
            identity_domain::authorization::DELETE_SERVICE_ACCOUNT,
            identity_domain::authorization::service_account(gone),
            SystemClock.now(),
        )
        .principal(gone);

        grants.forget(gone, &deleted).await.unwrap();

        assert!(store.roles_of(gone).await.unwrap().is_empty());
        assert_eq!(store.roles_of(kept).await.unwrap().len(), 1);
        let latest = ChangeLog::list(&store, &ChangeFilter::default(), PageRequest::default())
            .await
            .unwrap()
            .into_items()
            .remove(0);
        assert_eq!(latest, deleted, "access recorded it as identity made it");
    }
}
