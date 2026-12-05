use std::sync::Arc;

use identity_domain::{
    AccessClaims, AccessTokens, ClientSecretRepository, IdentityError, SessionId, Subject,
    TokenHash,
};
use kernel::{AppError, Clock};
use uuid::Uuid;

use crate::{IdentityPorts, ServiceToken, SessionSettings};

/// Exchanges a service account's client id and secret for an access token,
/// as OAuth 2.0's client credentials grant does (RFC 6749, section 4.4).
/// The token lives as long as a user's, and names the service account; what
/// it may do is decided on each request by its roles, groups and policies.
///
/// Needs no permission: the secret is the proof. Fails with
/// `identity.invalid_client` (401) whatever is wrong, so that a caller
/// learns nothing about which ids or secrets exist.
#[derive(Clone)]
pub struct IssueServiceToken {
    secrets: Arc<dyn ClientSecretRepository>,
    access_tokens: Arc<dyn AccessTokens>,
    clock: Arc<dyn Clock>,
    settings: SessionSettings,
}

impl IssueServiceToken {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings) -> Self {
        Self {
            secrets: ports.client_secrets.clone(),
            access_tokens: ports.access_tokens.clone(),
            clock: ports.clock.clone(),
            settings,
        }
    }

    pub async fn execute(
        &self,
        client_id: &str,
        client_secret: &str,
    ) -> Result<ServiceToken, AppError> {
        let id = Uuid::parse_str(client_id).map_err(|_| IdentityError::InvalidClient)?;
        let now = self.clock.now();
        // Found by its hash: secrets are random and 256 bits long, so the
        // hash gives nothing away, and the lookup takes no longer for a
        // secret that nearly matches.
        let secret = self
            .secrets
            .find_by_hash(&TokenHash::of(client_secret))
            .await?
            .filter(|secret| secret.service_account_id() == id && secret.works_at(now));
        let Some(secret) = secret else {
            tracing::info!(client_id = %id, "client credentials refused");
            return Err(IdentityError::InvalidClient.into());
        };
        self.secrets.record_use(secret.id(), now).await?;
        let ttl = self.settings.access_token_ttl;
        let access_token = self.access_tokens.sign(&AccessClaims {
            subject: Subject::ServiceAccount(id),
            // Revoking the secret stops the tokens it bought.
            session: Some(SessionId::from_uuid(secret.id())),
            issued_at: now,
            expires_at: now + ttl,
        })?;
        Ok(ServiceToken {
            access_token,
            expires_in_secs: ttl.num_seconds(),
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use identity_domain::{ClientSecretRepository, TokenHash};
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn a_secret_buys_a_token_that_names_its_service_account() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;

        let token = harness
            .service_accounts
            .issue_service_token
            .execute(&id.to_string(), &secret.value)
            .await
            .unwrap();

        assert_eq!(token.expires_in_secs, 15 * 60);
        assert!(!format!("{token:?}").contains(&token.access_token));
        let actor = harness
            .use_cases
            .authenticate
            .execute(&token.access_token)
            .await
            .unwrap();
        assert_eq!(actor.service_account_id(), Some(id));
        assert_eq!(actor.user_id(), None);
        let stored = harness
            .store
            .find_by_hash(&TokenHash::of(&secret.value))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.last_used_at(), Some(harness.now()));
    }

    #[tokio::test]
    async fn anything_wrong_is_invalid_client() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let other = harness.service_account("crm").await;
        let secret = harness.secret(id).await;
        let expiring = harness.secret_for_days(other, 1).await;

        for (client_id, client_secret) in [
            (id.to_string(), "not the secret".to_owned()),
            (other.to_string(), secret.value.clone()),
            (Uuid::now_v7().to_string(), secret.value.clone()),
            ("not an id".to_owned(), secret.value.clone()),
        ] {
            let refused = harness
                .service_accounts
                .issue_service_token
                .execute(&client_id, &client_secret)
                .await;
            assert_eq!(refused.unwrap_err().code(), "identity.invalid_client");
        }
        let expired = harness
            .service_accounts_at(TimeDelta::days(1))
            .issue_service_token
            .execute(&other.to_string(), &expiring.value)
            .await;
        assert_eq!(expired.unwrap_err().code(), "identity.invalid_client");
    }
}
