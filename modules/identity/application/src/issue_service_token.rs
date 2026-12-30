use std::sync::Arc;

use identity_domain::{
    AccessClaims, AccessTokens, AttemptFlow, ClientSecretRepository, IdentityError, Resources,
    RevokedTokens, ServiceAccountRepository, SessionId, Subject, TokenHash,
};
use kernel::{Actor, AppError, Clock};
use uuid::Uuid;

use crate::{
    AppSettings, AttemptLimits, IdentityPorts, ServiceToken, SessionSettings,
    attempts::{Attempts, Target},
    sessions::issue_time,
};

/// Exchanges a service account's client id and secret for an access token,
/// as OAuth 2.0's client credentials grant does (RFC 6749, section 4.4).
/// The token lives as long as a user's, and names the service account; what
/// it may do is decided on each request by its roles, groups and policies.
///
/// Needs no permission: the secret is the proof. Fails with
/// `identity.invalid_client` (401) whatever is wrong, so that a caller
/// learns nothing about which ids or secrets exist. The account is only read
/// for whoever has its secret. One whose row somebody changed in the
/// database gets no token, since to everybody else it is not there
/// (ADR 0182).
///
/// A client may ask for a token for one part of the API alone, by its
/// address, as OAuth's `resource` (RFC 8707): it opens that part and nothing
/// else, neither REST nor GraphQL. One that this server has no part at gets
/// `identity.invalid_target`.
///
/// Attempts are counted first, from the caller's address only, and those
/// past the limit get `identity.too_many_attempts` before any secret is
/// looked up. Never per client id: a secret cannot be guessed, and anyone
/// who knows the id could keep its program from getting tokens.
#[derive(Clone)]
pub struct IssueServiceToken {
    accounts: Arc<dyn ServiceAccountRepository>,
    secrets: Arc<dyn ClientSecretRepository>,
    access_tokens: Arc<dyn AccessTokens>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
    attempts: Attempts,
    settings: SessionSettings,
    resources: Resources,
}

impl IssueServiceToken {
    pub fn new(
        ports: &IdentityPorts,
        settings: SessionSettings,
        limits: &AttemptLimits,
        apps: &AppSettings,
    ) -> Self {
        Self {
            accounts: ports.service_accounts.clone(),
            secrets: ports.client_secrets.clone(),
            access_tokens: ports.access_tokens.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
            attempts: Attempts::new(ports.attempts.clone(), ports.clock.clone(), limits),
            settings,
            resources: apps.resources.clone(),
        }
    }

    /// `actor` is whoever is calling, with or without a token: only its
    /// address counts. `resource` is the one part of the API that the token
    /// is to be for, if the client asked for one.
    // authorization: the token endpoint, identity's flow that proves who the
    // caller is by a client secret, which no policy governs (ADR 0033).
    pub async fn execute(
        &self,
        actor: &Actor,
        client_id: &str,
        client_secret: &str,
        resource: Option<&str>,
    ) -> Result<ServiceToken, AppError> {
        self.attempts
            .count(AttemptFlow::ClientCredentials, actor, Target::None)
            .await?;
        let resource = match resource {
            Some(asked) => Some(self.resources.named(asked)?.to_owned()),
            None => None,
        };
        let id = Uuid::parse_str(client_id).map_err(|_| IdentityError::InvalidClient)?;
        // Before the secret is found, so that what lists its tokens as it is
        // revoked, or as its account is deleted, outlives this one.
        let now = issue_time(&*self.revoked, &*self.clock).await;
        // Found by its hash: secrets are random and 256 bits long, so the
        // hash gives nothing away, and the lookup takes no longer for a
        // secret that nearly matches.
        let secret = self
            .secrets
            .find_by_hash(&TokenHash::of(client_secret))
            .await?
            .filter(|secret| secret.service_account_id() == id && secret.works_at(now));
        let account = match &secret {
            Some(_) => self.accounts.find(id).await?,
            None => None,
        };
        let (Some(secret), Some(_)) = (secret, account) else {
            tracing::info!(client_id = %id, "client credentials refused");
            return Err(IdentityError::InvalidClient.into());
        };
        self.secrets.record_use(secret.id(), now).await?;
        let ttl = self.settings.access_token_ttl;
        let access_token = self.access_tokens.sign(&AccessClaims {
            subject: Subject::ServiceAccount(id),
            // Revoking the secret stops the tokens it bought.
            session: Some(SessionId::from_uuid(secret.id())),
            resource,
            app: None,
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
    use identity_domain::{ClientSecretRepository, TokenHash};
    use kernel::{Actor, ErrorKind, TimeDelta};
    use uuid::Uuid;

    use crate::{
        AttemptLimits, Caller, FlowLimits,
        testing::{ADDRESS, Harness, OTHER_ADDRESS, RESOURCE, limit},
    };

    /// Whoever has the secret, and can write to the database, would else keep
    /// a program going that no admin finds, or can stop.
    #[tokio::test]
    async fn an_account_that_somebody_changed_in_the_database_gets_no_token() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let changed = harness.with_changed_service_accounts();

        let refused = changed
            .issue_service_token
            .execute(&Actor::anonymous(), &id.to_string(), &secret.value, None)
            .await;

        assert_eq!(refused.unwrap_err().code(), "identity.invalid_client");
        let hash = TokenHash::of(&secret.value);
        let stored = harness.store.find_by_hash(&hash).await.unwrap().unwrap();
        assert_eq!(stored.last_used_at(), None, "it was not exchanged");
    }

    #[tokio::test]
    async fn past_its_limit_an_address_gets_no_token_and_no_secret_is_looked_up() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let limits = AttemptLimits {
            client_credentials: FlowLimits {
                per_address: limit(2),
                per_account: limit(1),
            },
            ..harness.limits()
        };
        let issue = harness
            .service_accounts_limited(&limits)
            .issue_service_token;
        let from = |ip| Actor::anonymous().with_source_ip(ip);

        for _ in 0..2 {
            issue
                .execute(&from(ADDRESS), &id.to_string(), &secret.value, None)
                .await
                .unwrap();
        }
        let refused = issue
            .execute(&from(ADDRESS), &id.to_string(), &secret.value, None)
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::TooManyRequests);
        assert_eq!(refused.code(), "identity.too_many_attempts");
        for ip in [OTHER_ADDRESS, OTHER_ADDRESS] {
            issue
                .execute(&from(ip), &id.to_string(), &secret.value, None)
                .await
                .expect("another address, and the client id is never counted");
        }
    }

    #[tokio::test]
    async fn no_token_is_issued_while_attempts_cannot_be_counted() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;

        let err = harness
            .with_attempts_unreachable()
            .service_accounts()
            .unwrap()
            .issue_service_token
            .execute(
                &Actor::anonymous().with_source_ip(ADDRESS),
                &id.to_string(),
                &secret.value,
                None,
            )
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
    }

    #[tokio::test]
    async fn a_secret_buys_a_token_that_names_its_service_account() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;

        let token = harness
            .service_accounts
            .issue_service_token
            .execute(&Actor::anonymous(), &id.to_string(), &secret.value, None)
            .await
            .unwrap();

        assert_eq!(token.expires_in_secs, 15 * 60);
        assert!(!format!("{token:?}").contains(&token.access_token));
        let Caller { actor, session } = harness
            .use_cases
            .authenticate
            .execute(&token.access_token)
            .await
            .unwrap();
        assert_eq!(actor.service_account_id(), Some(id));
        assert_eq!(actor.user_id(), None);
        assert_eq!(session, None, "only a user has sessions");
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
                .execute(&Actor::anonymous(), &client_id, &client_secret, None)
                .await;
            assert_eq!(refused.unwrap_err().code(), "identity.invalid_client");
        }
        let expired = harness
            .service_accounts_at(TimeDelta::days(1))
            .issue_service_token
            .execute(
                &Actor::anonymous(),
                &other.to_string(),
                &expiring.value,
                None,
            )
            .await;
        assert_eq!(expired.unwrap_err().code(), "identity.invalid_client");
    }

    #[tokio::test]
    async fn a_token_for_one_part_of_the_api_opens_that_part_alone() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let issue = &harness.service_accounts.issue_service_token;
        let buy = async |resource| {
            let anyone = Actor::anonymous();
            issue
                .execute(&anyone, &id.to_string(), &secret.value, Some(resource))
                .await
        };

        let token = buy(RESOURCE).await.unwrap().access_token;

        let actor = harness
            .use_cases
            .authenticate
            .for_resource(&token, RESOURCE)
            .await
            .unwrap();
        assert_eq!(actor.service_account_id(), Some(id));
        assert!(!harness.works(&token).await, "REST and GraphQL refuse it");
        let refused = buy("https://api.example.com/graphql").await.unwrap_err();
        assert_eq!(refused.code(), "identity.invalid_target");
        assert_eq!(refused.kind(), ErrorKind::Validation);

        let caller = harness.admin();
        let revoke = &harness.service_accounts.revoke_client_secret;
        revoke.execute(&caller, id, secret.secret.id).await.unwrap();
        assert!(!harness.opens(&token).await, "revoked with its secret");
    }
}
