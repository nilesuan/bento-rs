use std::sync::Arc;

use identity_domain::{
    ClientSecretRepository, IdentityError, RevokedTokens, SessionId,
    authorization::{self, REVOKE_CLIENT_SECRET},
};
use kernel::{Actor, AppError, Authorizer, Clock};
use uuid::Uuid;

use crate::{IdentityPorts, SessionSettings};

/// Revokes a client secret of a service account: it stops working at
/// once, and so do the access tokens it was exchanged for (ADR 0026).
/// Revoking it again changes nothing. Needs `identity:RevokeClientSecret`
/// on `urn:bento::identity:service-account/<id>`: the built-in `IdentitySelfService`
/// policy lets every service account revoke its own.
#[derive(Clone)]
pub struct RevokeClientSecret {
    authorizer: Arc<dyn Authorizer>,
    secrets: Arc<dyn ClientSecretRepository>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    settings: SessionSettings,
}

impl RevokeClientSecret {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            secrets: ports.client_secrets.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            settings,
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
        // Once the secret is known to be the service account's: revoking
        // it again, if this fails, does this again.
        self.revoked
            .revoke_sessions(
                &[SessionId::from_uuid(secret_id)],
                self.settings.revocation_ttl(),
            )
            .await?;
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

    #[tokio::test]
    async fn the_tokens_a_revoked_secret_bought_stop_and_others_go_on() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let (first, second) = (harness.secret(id).await, harness.secret(id).await);
        let buy = |value: String| {
            let issue = harness.service_accounts.issue_service_token.clone();
            async move {
                issue
                    .execute(&id.to_string(), &value)
                    .await
                    .unwrap()
                    .access_token
            }
        };
        let (bought, other) = (
            buy(first.value.clone()).await,
            buy(second.value.clone()).await,
        );

        harness
            .service_accounts
            .revoke_client_secret
            .execute(&harness.admin(), id, first.secret.id)
            .await
            .unwrap();

        assert!(!harness.works(&bought).await);
        assert!(harness.works(&other).await);
    }
}
