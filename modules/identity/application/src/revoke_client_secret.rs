use std::sync::Arc;

use identity_domain::{
    ClientSecretRepository, IdentityError,
    authorization::{self, REVOKE_CLIENT_SECRET},
};
use kernel::{Actor, AppError, Authorizer, Clock};
use uuid::Uuid;

use crate::IdentityPorts;

/// Revokes a client secret of a service account: it stops working at
/// once. Access tokens it was exchanged for work until they expire.
/// Revoking it again changes nothing. Needs `identity:RevokeClientSecret`
/// on `identity:service-account/<id>`: the built-in `IdentitySelfService`
/// policy lets every service account revoke its own.
#[derive(Clone)]
pub struct RevokeClientSecret {
    authorizer: Arc<dyn Authorizer>,
    secrets: Arc<dyn ClientSecretRepository>,
    clock: Arc<dyn Clock>,
}

impl RevokeClientSecret {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            secrets: ports.client_secrets.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        service_account_id: Uuid,
        secret_id: Uuid,
    ) -> Result<(), AppError> {
        self.authorizer
            .authorize(
                actor,
                &REVOKE_CLIENT_SECRET.on(authorization::service_account(service_account_id)),
            )
            .await?;
        if !self
            .secrets
            .revoke(service_account_id, secret_id, self.clock.now())
            .await?
        {
            return Err(IdentityError::UnknownClientSecret.into());
        }
        tracing::info!(
            service_account.id = %service_account_id,
            client_secret.id = %secret_id,
            "client secret revoked"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn a_revoked_secret_buys_no_token() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let other = harness.service_account("crm").await;
        let secret = harness.secret(id).await;
        let revoke = |account, secret| {
            harness
                .service_accounts
                .revoke_client_secret
                .execute(&admin, account, secret)
        };

        for (account, secret_id) in [(other, secret.secret.id), (id, Uuid::now_v7())] {
            assert_eq!(
                revoke(account, secret_id).await.unwrap_err().code(),
                "identity.unknown_client_secret"
            );
        }
        revoke(id, secret.secret.id).await.unwrap();
        revoke(id, secret.secret.id).await.unwrap();

        let refused = harness
            .service_accounts
            .issue_service_token
            .execute(&id.to_string(), &secret.value)
            .await;
        assert_eq!(refused.unwrap_err().code(), "identity.invalid_client");
    }
}
