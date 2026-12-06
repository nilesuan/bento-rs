use std::sync::Arc;

use identity_domain::{
    IdentityError, PrincipalGrants, RevokedTokens, ServiceAccountRepository,
    authorization::{self, DELETE_SERVICE_ACCOUNT},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

use crate::{IdentityPorts, sessions::REVOCATION_TTL};

/// Deletes a service account, its client secrets, and the roles, groups
/// and policies it was given. Its secrets and its access tokens stop
/// working at once (ADR 0026). Needs `identity:DeleteServiceAccount` on
/// `urn:bento::identity:service-account/<id>`. Records who deleted it, and
/// when, twice (ADR 0041): the access module records taking away what it
/// was given, with its own changes, and this module the deletion.
#[derive(Clone)]
pub struct DeleteServiceAccount {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
    grants: Arc<dyn PrincipalGrants>,
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
}

impl DeleteServiceAccount {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
            grants: ports.grants.clone(),
            revoked: ports.revoked_tokens.clone(),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<(), AppError> {
        let resource = authorization::service_account(id);
        self.authorizer
            .authorize(actor, &DELETE_SERVICE_ACCOUNT.on(&resource))
            .await?;
        if self.accounts.find(id).await?.is_none() {
            return Err(IdentityError::UnknownServiceAccount.into());
        }
        // Its tokens, then its grants, then the account: if a step fails,
        // deleting again finishes the job, and what is done stays done. The
        // grants and the account are written in two modules' transactions,
        // each with a record of its own, so whichever step fails, what was
        // done is recorded.
        let now = self.clock.now();
        let deletion =
            || Change::new(actor, DELETE_SERVICE_ACCOUNT, resource.clone(), now).principal(id);
        self.revoked.revoke_principal(id, REVOCATION_TTL).await?;
        self.grants.forget(id, &deletion()).await?;
        let change = deletion();
        // Two deletions that race: the one that deletes it records it.
        if self.accounts.delete(id, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{ChangeLog, ClientSecretRepository, TokenHash};
    use kernel::{Actor, Change, ChangeFilter, ErrorKind, PageRequest};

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
            .execute(&Actor::anonymous(), &id.to_string(), &secret.value)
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
        let deleted = ChangeLog::list(
            &harness.store,
            &ChangeFilter::default(),
            PageRequest::default(),
        )
        .await
        .unwrap()
        .into_items()
        .remove(0);
        assert_eq!(deleted.action, "identity:DeleteServiceAccount");
        let forgotten = harness.grants.changes().remove(0);
        assert_ne!(forgotten.id, deleted.id, "each module's record is its own");
        assert_eq!(
            Change {
                id: deleted.id,
                ..forgotten
            },
            deleted,
            "access records the same change: who deleted it, how, and when"
        );
        let hash = TokenHash::of(&secret.value);
        assert_eq!(harness.store.find_by_hash(&hash).await.unwrap(), None);
        assert_eq!(
            delete().await.unwrap_err().code(),
            "identity.unknown_service_account"
        );
        assert_eq!(harness.grants.forgotten(), [id], "nothing more to forget");
    }
}
