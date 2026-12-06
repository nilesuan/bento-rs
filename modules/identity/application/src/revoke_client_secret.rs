use std::sync::Arc;

use identity_domain::{
    ClientSecretRepository, IdentityError, Revocation, RevokedTokens, SessionId,
    authorization::{self, REVOKE_CLIENT_SECRET},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

use crate::{IdentityPorts, sessions::REVOCATION_TTL};

/// Revokes a client secret of a service account: it stops working at
/// once, and so do the access tokens it was exchanged for (ADR 0026).
/// Revoking it again changes nothing. Needs `identity:RevokeClientSecret`
/// on `urn:bento::identity:service-account/<id>`: the built-in `IdentitySelfService`
/// policy lets every service account revoke its own. Records who revoked
/// it, and when (ADR 0041).
#[derive(Clone)]
pub struct RevokeClientSecret {
    authorizer: Arc<dyn Authorizer>,
    secrets: Arc<dyn ClientSecretRepository>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
}

impl RevokeClientSecret {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            secrets: ports.client_secrets.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        service_account_id: Uuid,
        secret_id: Uuid,
    ) -> Result<(), AppError> {
        let account = authorization::service_account(service_account_id);
        self.authorizer
            .authorize(actor, &REVOKE_CLIENT_SECRET.on(&account))
            .await?;
        let change = Change::new(actor, REVOKE_CLIENT_SECRET, account, self.clock.now())
            .related(authorization::client_secret(secret_id))
            .principal(service_account_id);
        match self
            .secrets
            .revoke(service_account_id, secret_id, &change)
            .await?
        {
            Revocation::Unknown => return Err(IdentityError::UnknownClientSecret.into()),
            // Saved with its record: logged now, since a retry after the
            // step below fails finds it revoked, and records nothing.
            Revocation::Revoked => change.trace(),
            Revocation::AlreadyRevoked => {}
        }
        // Once the secret is known to be the service account's: revoking
        // it again, if this fails, does this again.
        self.revoked
            .revoke_sessions(&[SessionId::from_uuid(secret_id)], REVOCATION_TTL)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Actor, ErrorKind, testing::TracedChanges};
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
            .execute(&Actor::anonymous(), &id.to_string(), &secret.value)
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
                    .execute(&Actor::anonymous(), &id.to_string(), &value)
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

    #[tokio::test]
    async fn a_revocation_is_logged_once_it_is_saved_even_if_its_tokens_stop_on_a_retry() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let client_id = id.to_string();
        let anonymous = Actor::anonymous();
        let buy = || {
            harness.service_accounts.issue_service_token.execute(
                &anonymous,
                &client_id,
                &secret.value,
            )
        };
        let bought = buy().await.unwrap().access_token;
        let traced = TracedChanges::start();

        let unanswered = harness
            .with_revocations_unreachable()
            .service_accounts()
            .unwrap()
            .revoke_client_secret
            .execute(&admin, id, secret.secret.id)
            .await
            .unwrap_err();
        let refused = buy().await;
        let still_works = harness.works(&bought).await;
        harness
            .service_accounts
            .revoke_client_secret
            .execute(&admin, id, secret.secret.id)
            .await
            .unwrap();

        assert_eq!(unanswered.kind(), ErrorKind::Internal);
        assert_eq!(
            refused.unwrap_err().code(),
            "identity.invalid_client",
            "the revocation was saved"
        );
        assert!(still_works, "its tokens stop on the retry");
        assert!(!harness.works(&bought).await);
        assert_eq!(
            traced.actions(),
            ["identity:RevokeClientSecret"],
            "logged when it was saved, and not again"
        );
    }
}
