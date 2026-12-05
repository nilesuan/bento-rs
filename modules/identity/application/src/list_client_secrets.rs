use std::sync::Arc;

use identity_domain::{
    ClientSecretRepository, IdentityError, ServiceAccountRepository,
    authorization::{self, LIST_CLIENT_SECRETS},
};
use kernel::{Actor, AppError, Authorizer, Clock};
use uuid::Uuid;

use crate::{ClientSecretView, IdentityPorts};

/// The client secrets of a service account that work, the newest first:
/// when each expires and was last used, never the secret. Needs
/// `identity:ListClientSecrets` on `urn:bento::identity:service-account/<id>`: the
/// built-in `IdentitySelfService` policy lets every service account list
/// its own.
#[derive(Clone)]
pub struct ListClientSecrets {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
    secrets: Arc<dyn ClientSecretRepository>,
    clock: Arc<dyn Clock>,
}

impl ListClientSecrets {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
            secrets: ports.client_secrets.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        service_account_id: Uuid,
    ) -> Result<Vec<ClientSecretView>, AppError> {
        self.authorizer
            .authorize(
                actor,
                &LIST_CLIENT_SECRETS.on(authorization::service_account(service_account_id)),
            )
            .await?;
        if self.accounts.find(service_account_id).await?.is_none() {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        let secrets = self
            .secrets
            .list_working(service_account_id, self.clock.now())
            .await?;
        Ok(secrets.iter().map(ClientSecretView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn lists_the_secrets_that_work() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let first = harness.secret(id).await;
        let second = harness.secret(id).await;
        let list = |id| {
            harness
                .service_accounts
                .list_client_secrets
                .execute(&admin, id)
        };

        let ids: Vec<_> = list(id).await.unwrap().iter().map(|s| s.id).collect();
        assert_eq!(ids, [second.secret.id, first.secret.id]);

        harness
            .service_accounts
            .revoke_client_secret
            .execute(&admin, id, first.secret.id)
            .await
            .unwrap();
        assert_eq!(list(id).await.unwrap(), [second.secret]);
        assert_eq!(
            list(Uuid::now_v7()).await.unwrap_err().code(),
            "identity.unknown_service_account"
        );
    }
}
