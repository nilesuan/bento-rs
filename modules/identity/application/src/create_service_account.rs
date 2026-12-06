use std::sync::Arc;

use identity_domain::{
    ServiceAccount, ServiceAccountRepository,
    authorization::{self, ALL_SERVICE_ACCOUNTS, CREATE_SERVICE_ACCOUNT},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::{IdentityPorts, ServiceAccountView};

/// Creates a service account, with no client secret yet and nothing it may
/// do but what the `service` role's policies allow: give it roles, groups
/// or policies, as a user. Needs `identity:CreateServiceAccount`. Records
/// who created it, and when (ADR 0041).
#[derive(Clone)]
pub struct CreateServiceAccount {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
    clock: Arc<dyn Clock>,
}

impl CreateServiceAccount {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        name: &str,
        description: &str,
    ) -> Result<ServiceAccountView, AppError> {
        self.authorizer
            .authorize(actor, &CREATE_SERVICE_ACCOUNT.on(ALL_SERVICE_ACCOUNTS))
            .await?;
        let account = ServiceAccount::create(name, description, self.clock.now())?;
        let change = Change::new(
            actor,
            CREATE_SERVICE_ACCOUNT,
            authorization::service_account(account.id()),
            account.created_at(),
        )
        .principal(account.id());
        self.accounts.insert(&account, &change).await?;
        change.trace();
        Ok(account.into())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn creates_one_per_name() {
        let harness = Harness::new();
        let admin = harness.admin();
        let create = |name| {
            harness.service_accounts.create_service_account.execute(
                &admin,
                name,
                "Sends the invoices.",
            )
        };

        let account = create("billing-worker").await.unwrap();

        assert_eq!(account.name, "billing-worker");
        assert_eq!(account.description, "Sends the invoices.");
        assert_eq!(
            harness.authorizer.asked()[0].action().name(),
            "identity:CreateServiceAccount"
        );
        for (name, code) in [
            ("billing-worker", "identity.service_account_name_taken"),
            ("Billing Worker", "identity.invalid_service_account_name"),
        ] {
            assert_eq!(create(name).await.unwrap_err().code(), code);
        }
        let denied = harness
            .denying()
            .create_service_account
            .execute(&admin, "etl", "")
            .await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }
}
