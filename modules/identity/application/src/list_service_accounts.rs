use std::sync::Arc;

use identity_domain::{
    ServiceAccountRepository,
    authorization::{ALL_SERVICE_ACCOUNTS, LIST_SERVICE_ACCOUNTS},
};
use kernel::{Actor, AppError, Authorizer, Page, PageRequest};

use crate::{IdentityPorts, ServiceAccountView};

/// The service accounts, a page at a time, the most recently created
/// first. Needs `identity:ListServiceAccounts`.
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
        self.authorizer
            .authorize(actor, &LIST_SERVICE_ACCOUNTS.on(ALL_SERVICE_ACCOUNTS))
            .await?;
        Ok(self
            .accounts
            .list(page)
            .await?
            .map(ServiceAccountView::from))
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use kernel::PageRequest;

    use crate::testing::Harness;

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
            .execute(&admin, PageRequest::default())
            .await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }
}
