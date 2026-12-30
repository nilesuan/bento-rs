use std::sync::Arc;

use identity_domain::{
    ClientSecretRepository, IdentityError, Revocation, SessionId,
    authorization::{self, REVOKE_CLIENT_SECRET},
    jobs::RevocationFlow,
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use uuid::Uuid;

use crate::{IdentityPorts, revocations::SessionRevocations};

/// Revokes a client secret of a service account: it stops working at
/// once, and so do the access tokens it was exchanged for (ADR 0026).
/// Revoking it again changes nothing. Needs `identity:RevokeClientSecret`
/// on `urn:bento::identity:service-account/<id>`: the built-in `IdentitySelfService`
/// policy lets every service account revoke its own. Records who revoked
/// it, and when (ADR 0041). If the list of revoked tokens cannot list its
/// access tokens, a job lists them once it answers (ADR 0093). Revoking it
/// again lists them at once, and while the list still refuses, answers 500
/// again but queues no other job: only the revocation that revoked it
/// queues one.
#[derive(Clone)]
pub struct RevokeClientSecret {
    authorizer: Arc<dyn Authorizer>,
    secrets: Arc<dyn ClientSecretRepository>,
    revocations: SessionRevocations,
    clock: Arc<dyn Clock>,
}

impl RevokeClientSecret {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            secrets: ports.client_secrets.clone(),
            revocations: SessionRevocations::new(ports),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        service_account_id: Uuid,
        secret_id: Uuid,
    ) -> Result<(), AppError> {
        let request = authorization::on_secrets_of(service_account_id, REVOKE_CLIENT_SECRET, actor);
        self.authorizer.authorize(actor, &request).await?;
        let now = self.clock.now();
        let change = Change::new(
            actor,
            REVOKE_CLIENT_SECRET,
            authorization::service_account(service_account_id),
            now,
        )
        .related(authorization::client_secret(secret_id))
        .principal(service_account_id);
        let revoked_now = match self
            .secrets
            .revoke(service_account_id, secret_id, &change)
            .await?
        {
            Revocation::Unknown => return Err(IdentityError::UnknownClientSecret.into()),
            // Saved with its record: logged now, since a retry after the
            // step below fails finds it revoked, and records nothing.
            Revocation::Revoked => {
                change.trace();
                true
            }
            Revocation::AlreadyRevoked => false,
        };
        // Once the secret is known to be the service account's. Its tokens
        // carry its id as their session.
        let sessions = [SessionId::from_uuid(secret_id)];
        if !revoked_now {
            // By an earlier call, which listed its tokens or queued a job
            // that lists them: this tries the list again, and queues none.
            return self.revocations.list_again(&sessions).await;
        }
        self.revocations
            .revoke(
                RevocationFlow::ClientSecretRevocation,
                service_account_id,
                &sessions,
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::jobs::RevocationToList;
    use kernel::{Actor, ErrorKind, testing::TracedChanges};
    use uuid::Uuid;

    use crate::{
        sessions::REVOCATION_TTL,
        testing::{Harness, TracedWarnings, UNLISTED},
    };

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
            .execute(&Actor::anonymous(), &id.to_string(), &secret.value, None)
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
                    .execute(&Actor::anonymous(), &id.to_string(), &value, None)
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
                None,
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

    #[tokio::test]
    async fn a_revocation_while_the_list_refuses_queues_a_job_that_lists_its_tokens_once_it_answers()
     {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let (secret, other) = (harness.secret(id).await, harness.secret(id).await);
        let buy = |value: String| {
            let issue = harness.service_accounts.issue_service_token.clone();
            async move {
                issue
                    .execute(&Actor::anonymous(), &id.to_string(), &value, None)
                    .await
                    .unwrap()
                    .access_token
            }
        };
        let (bought, kept) = (
            buy(secret.value.clone()).await,
            buy(other.value.clone()).await,
        );
        let traced = TracedWarnings::start();

        let refused = harness
            .with_revocations_refused()
            .service_accounts()
            .unwrap()
            .revoke_client_secret
            .execute(&admin, id, secret.secret.id)
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::Internal, "a 500, as before");
        assert!(harness.works(&bought).await, "not listed yet");
        assert_eq!(
            harness.revocations_to_list(),
            [RevocationToList {
                flow: "client_secret_revocation".to_owned(),
                principal: id,
                sessions: vec![secret.secret.id],
                until: harness.now() + REVOCATION_TTL,
            }]
        );
        let logged = traced.saying(UNLISTED);
        let [event] = &logged[..] else {
            panic!("one event: {:?}", traced.events());
        };
        assert_eq!(event.fields["flow"], "client_secret_revocation");
        assert_eq!(event.fields["principal"], id.to_string());
        for secret in [secret.value.as_str(), &bought] {
            assert!(!event.text().contains(secret), "{event:?}");
        }

        harness.run_listing_jobs().await;

        assert!(!harness.works(&bought).await);
        assert!(harness.works(&kept).await, "its other secret's go on");
    }

    #[tokio::test]
    async fn revoking_a_secret_again_while_the_list_refuses_tries_it_at_once_and_queues_no_other_job()
     {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let secret = harness.secret(id).await;
        let bought = harness
            .service_accounts
            .issue_service_token
            .execute(&Actor::anonymous(), &id.to_string(), &secret.value, None)
            .await
            .unwrap()
            .access_token;
        let list = harness.refusing_writes();
        let refusing = harness.with_revoked_tokens(list.clone());
        let revoke = &refusing.service_accounts().unwrap().revoke_client_secret;

        // An admin, or the service account with the token the secret bought,
        // which still works, tries again, and again.
        for _ in 0..3 {
            let refused = revoke
                .execute(&admin, id, secret.secret.id)
                .await
                .unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Internal, "a 500 each time");
        }

        assert_eq!(list.sessions().len(), 3, "each tried the list at once");
        let queued = harness.revocations_to_list();
        let [job] = &queued[..] else {
            panic!("one job, for the revocation that revoked it: {queued:?}");
        };
        assert_eq!(job.flow, "client_secret_revocation");
        assert!(harness.works(&bought).await, "not listed yet");

        harness.run_listing_jobs().await;

        assert!(!harness.works(&bought).await);
    }
}
