use std::sync::Arc;

use identity_domain::{
    ServiceAccountRepository,
    authorization::{ALL_SERVICE_ACCOUNTS, GET_SERVICE_ACCOUNT, LIST_SERVICE_ACCOUNTS},
};
use kernel::{AccessRequest, Actor, AppError, Authorizer, Page, PageRequest};

use crate::{IdentityPorts, ServiceAccountView};

/// The service accounts, a page at a time, the most recently created
/// first. Needs `identity:ListServiceAccounts` on
/// `urn:bento::identity:service-account/*`. Then, since the page shows what
/// reading each account shows, it asks `identity:ListServiceAccounts` and
/// `identity:GetServiceAccount` on the same for each account on the page,
/// and refuses the whole page if one is refused: a caller who may not read
/// service accounts gets no page that holds one (ADR 0071, ADR 0077).
#[derive(Clone)]
pub struct ListServiceAccounts {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
}

impl ListServiceAccounts {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        page: PageRequest,
    ) -> Result<Page<ServiceAccountView>, AppError> {
        let permissions = self
            .authorizer
            .authorize_first(actor, &LIST_SERVICE_ACCOUNTS.on(ALL_SERVICE_ACCOUNTS))
            .await?;
        let accounts = self.accounts.list(page).await?;
        // A service account has no facts for a policy to test, so the asks
        // about each account are the same, and are made for each account all
        // the same, as a list whose items have facts makes them.
        let each: Vec<AccessRequest> = accounts
            .items()
            .iter()
            .flat_map(|_account| {
                [LIST_SERVICE_ACCOUNTS, GET_SERVICE_ACCOUNT]
                    .map(|action| action.on(ALL_SERVICE_ACCOUNTS))
            })
            .collect();
        permissions.authorize_each(&each).await?;
        Ok(accounts.map(ServiceAccountView::from))
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        TimeDelta,
        testing::{FakeAuthorizer, unreadable_page},
    };

    use super::*;
    use crate::testing::Harness;

    /// The list, on the harness's stores, asking `authorizer`.
    fn list_asking(harness: &Harness, authorizer: Arc<FakeAuthorizer>) -> ListServiceAccounts {
        ListServiceAccounts::new(&IdentityPorts {
            authorizer,
            ..harness.ports()
        })
    }

    #[tokio::test]
    async fn asks_about_each_account_on_the_page_for_both_actions() {
        let harness = Harness::new();
        harness.service_account("etl").await;
        harness.service_account("billing-worker").await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let page = list_asking(&harness, authorizer.clone())
            .execute(&harness.admin(), PageRequest::default())
            .await
            .unwrap();

        assert_eq!(page.items().len(), 2);
        let (all, read) = (
            LIST_SERVICE_ACCOUNTS.on(ALL_SERVICE_ACCOUNTS),
            GET_SERVICE_ACCOUNT.on(ALL_SERVICE_ACCOUNTS),
        );
        assert_eq!(
            authorizer.asked(),
            [all.clone(), all.clone(), read.clone(), all, read],
            "the list, then both actions for each account on the page, on the list's resource"
        );
        assert_eq!(authorizer.reads(), 1, "of the caller's policies");
    }

    #[tokio::test]
    async fn a_caller_who_may_not_read_service_accounts_may_not_list_them() {
        let harness = Harness::new();
        let list = list_asking(
            &harness,
            Arc::new(FakeAuthorizer::allowing(|_, request| {
                request.action() == LIST_SERVICE_ACCOUNTS
            })),
        );
        let caller = harness.admin();

        let empty = list.execute(&caller, PageRequest::default()).await.unwrap();
        harness.service_account("etl").await;
        let err = list
            .execute(&caller, PageRequest::default())
            .await
            .unwrap_err();

        assert!(
            empty.items().is_empty(),
            "an empty page has no account to read"
        );
        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(
            err.message(),
            "you may not perform identity:GetServiceAccount on \
             urn:bento::identity:service-account/*: no policy allows it",
            "it names no account"
        );
    }

    #[tokio::test]
    async fn lists_the_newest_first_to_whoever_may() {
        let harness = Harness::new();
        let admin = harness.admin();
        let older = harness.service_account("etl").await;
        let newer = harness
            .service_accounts_at(TimeDelta::seconds(1))
            .create_service_account
            .execute(&admin, "billing-worker", "")
            .await
            .unwrap()
            .id;

        let page = harness
            .service_accounts
            .list_service_accounts
            .execute(&admin, PageRequest::default())
            .await
            .unwrap();

        let ids: Vec<_> = page.items().iter().map(|account| account.id).collect();
        assert_eq!(ids, [newer, older]);
        assert_eq!(
            harness.authorizer.asked().last().unwrap().resource(),
            "urn:bento::identity:service-account/*"
        );
        let denied = harness
            .denying()
            .list_service_accounts
            .execute(&admin, unreadable_page())
            .await;
        assert_eq!(
            denied.unwrap_err().code(),
            "authorization.denied",
            "before it reads a page"
        );
    }
}
