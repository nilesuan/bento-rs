use std::sync::Arc;

use identity_domain::{
    IdentityError, PrincipalGrants, ServiceAccountRepository,
    authorization::{self, DELETE_SERVICE_ACCOUNT},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::IdentityPorts;

/// Deletes a service account, its client secrets, and the roles, groups
/// and policies it was given. Its secrets stop working at once; an access
/// token it holds already works until it expires, but holds only the
/// `service` role. Needs `identity:DeleteServiceAccount` on
/// `identity:service-account/<id>`.
#[derive(Clone)]
pub struct DeleteServiceAccount {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
    grants: Arc<dyn PrincipalGrants>,
}

impl DeleteServiceAccount {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
            grants: ports.grants.clone(),
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        self.authorizer
            .authorize(
                actor,
                &DELETE_SERVICE_ACCOUNT.on(authorization::service_account(id)),
            )
            .await?;
        if self.accounts.find(id).await?.is_none() {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        // Grants first: if deleting the account then fails, trying again
        // finishes the job, and the account has lost its grants already.
        self.grants.forget(id).await?;
        self.accounts.delete(id).await?;
        tracing::info!(service_account.id = %id, "service account deleted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{ClientSecretRepository, TokenHash};

    use crate::testing::Harness;

    #[tokio::test]
    async fn deletes_the_account_its_secrets_and_its_grants() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let delete = || {
            harness
                .service_accounts
                .delete_service_account
                .execute(&admin, id)
        };

        delete().await.unwrap();

        assert_eq!(harness.grants.forgotten(), [id]);
        let hash = TokenHash::of(&secret.value);
        assert_eq!(harness.store.find_by_hash(&hash).await.unwrap(), None);
        assert_eq!(
            delete().await.unwrap_err().code(),
            "identity.unknown_service_account"
        );
        assert_eq!(harness.grants.forgotten(), [id], "nothing more to forget");
    }
}
