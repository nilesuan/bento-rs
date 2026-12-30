use std::sync::Arc;

use identity_domain::{
    ClientSecret, ClientSecretRepository,
    authorization::{self, CREATE_CLIENT_SECRET},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

use crate::{ClientSecretView, IdentityPorts, NewClientSecret};

/// Creates a client secret for a service account, working for 1 to 365
/// days (90 by default), and returns it, this once: only its hash is kept.
/// A service account has at most two secrets that work, so that it can
/// rotate: create a second, move to it, revoke the first.
///
/// Needs `identity:CreateClientSecret` on `urn:bento::identity:service-account/<id>`:
/// the built-in `IdentitySelfService` policy lets every service account
/// create its own. Records who created it, and when (ADR 0041).
#[derive(Clone)]
pub struct CreateClientSecret {
    authorizer: Arc<dyn Authorizer>,
    secrets: Arc<dyn ClientSecretRepository>,
    clock: Arc<dyn Clock>,
}

impl CreateClientSecret {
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
        lifetime_days: Option<u32>,
    ) -> Result<NewClientSecret, AppError> {
        let request = authorization::on_secrets_of(service_account_id, CREATE_CLIENT_SECRET, actor);
        self.authorizer.authorize(actor, &request).await?;
        let now = self.clock.now();
        let (secret, value) = ClientSecret::issue(service_account_id, lifetime_days, now)?;
        let change = Change::new(
            actor,
            CREATE_CLIENT_SECRET,
            authorization::service_account(service_account_id),
            now,
        )
        .related(authorization::client_secret(secret.id()))
        .principal(service_account_id);
        self.secrets.insert(&secret, &change).await?;
        change.trace();
        Ok(NewClientSecret {
            service_account_id,
            secret: ClientSecretView::from(&secret),
            value: value.expose().to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use kernel::TimeDelta;
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn hands_over_a_secret_once_and_two_at_most() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let create = |id, days| {
            harness
                .service_accounts
                .create_client_secret
                .execute(&admin, id, days)
        };

        let first = create(id, None).await.unwrap();
        let second = create(id, Some(7)).await.unwrap();

        assert_eq!(first.service_account_id, id);
        assert_eq!(first.value.len(), 43);
        assert_ne!(first.value, second.value);
        assert_eq!(
            first.secret.expires_at - first.secret.created_at,
            TimeDelta::days(90)
        );
        assert_eq!(
            second.secret.expires_at - second.secret.created_at,
            TimeDelta::days(7)
        );
        assert!(!format!("{first:?}").contains(&first.value));
        for (account, days, code) in [
            (id, None, "identity.too_many_client_secrets"),
            (id, Some(366), "identity.invalid_secret_lifetime"),
            (Uuid::now_v7(), None, "identity.unknown_service_account"),
        ] {
            assert_eq!(create(account, days).await.unwrap_err().code(), code);
        }
    }
}
