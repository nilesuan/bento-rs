use std::sync::Arc;

use identity_domain::{
    IdentityError, PrincipalGrants, RevokedTokens, ServiceAccountRepository,
    authorization::{self, DELETE_SERVICE_ACCOUNT},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::{IdentityPorts, SessionSettings};

/// Deletes a service account, its client secrets, and the roles, groups
/// and policies it was given. Its secrets and its access tokens stop
/// working at once (ADR 0026). Needs `identity:DeleteServiceAccount` on
/// `urn:bento::identity:service-account/<id>`.
#[derive(Clone)]
pub struct DeleteServiceAccount {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
    grants: Arc<dyn PrincipalGrants>,
    revoked: Arc<dyn RevokedTokens>,
    settings: SessionSettings,
}

impl DeleteServiceAccount {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
            grants: ports.grants.clone(),
            revoked: ports.revoked_tokens.clone(),
            settings,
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
        // Its tokens, then its grants, then the account: if a step fails,
        // deleting again finishes the job, and what is done stays done.
        self.revoked
            .revoke_principal(id, self.settings.revocation_ttl())
            .await?;
        self.grants.forget(id).await?;
        self.accounts.delete(id).await?;
        tracing::info!(service_account.id = %id, "service account deleted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{ClientSecretRepository, TokenHash};
    use kernel::ErrorKind;

    use crate::testing::Harness;

    #[tokio::test]
    async fn deletes_the_account_its_secrets_its_tokens_and_its_grants() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let token = harness
            .service_accounts
            .issue_service_token
            .execute(&id.to_string(), &secret.value)
            .await
            .unwrap()
            .access_token;
        let delete = || {
            harness
                .service_accounts
                .delete_service_account
                .execute(&admin, id)
        };

        let unanswered = harness
            .with_revocations_unreachable()
            .service_accounts()
            .unwrap()
            .delete_service_account
            .execute(&admin, id)
            .await
            .unwrap_err();
        assert_eq!(unanswered.kind(), ErrorKind::Internal);
        assert!(harness.grants.forgotten().is_empty(), "nothing was done");
        assert!(harness.works(&token).await);

        delete().await.unwrap();

        assert!(!harness.works(&token).await, "its access tokens stop");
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
