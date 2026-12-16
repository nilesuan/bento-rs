use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use identity_contracts::TokenRevocation;
use identity_domain::RevokedTokens;
use kernel::{AppError, TimeDelta};
use uuid::Uuid;

use crate::sessions::deleted_user_revocation;

/// The identity module's [`TokenRevocation`] contract, over its list of
/// revoked tokens. It lists a user for as long as the identity eraser,
/// [`EraseUserIdentity`](crate::EraseUserIdentity), does (ADR 0074).
pub struct TokenRevocationService {
    revoked: Arc<dyn RevokedTokens>,
    /// How long a user stays on the list.
    revocation: TimeDelta,
}

impl TokenRevocationService {
    /// `request_timeout` is the longest a request may run
    /// (`APP_REQUEST_TIMEOUT_SECS`). A refresh that was past its check of
    /// the account when the account went issues its access token within
    /// that time: a user stays on the list long enough to refuse that token
    /// until it has expired, if their account goes within a minute of the
    /// entry.
    pub fn new(revoked: Arc<dyn RevokedTokens>, request_timeout: Duration) -> Self {
        Self {
            revoked,
            revocation: deleted_user_revocation(request_timeout),
        }
    }
}

#[async_trait]
impl TokenRevocation for TokenRevocationService {
    async fn revoke_user(&self, id: Uuid) -> Result<(), AppError> {
        self.revoked.revoke_principal(id, self.revocation).await
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::{AccessClaims, SessionId, Subject};
    use kernel::ErrorKind;

    use super::*;
    use crate::{
        MAX_ACCESS_TOKEN_TTL,
        testing::{Harness, NotedRevocations, PASSWORD, UnreachableRevokedTokens},
    };

    /// The longest a request may run, by default.
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

    #[tokio::test]
    async fn stops_every_token_of_the_user_and_no_one_elses() {
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let again = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let bob = harness.sign_up("bob@example.com").await;
        let revocation =
            TokenRevocationService::new(harness.ports().revoked_tokens, REQUEST_TIMEOUT);

        revocation.revoke_user(ada.user_id).await.unwrap();
        // Again, as a request that is tried again does: no harm done.
        revocation.revoke_user(ada.user_id).await.unwrap();

        assert!(!harness.works(&ada.access_token).await);
        assert!(
            !harness.works(&again.access_token).await,
            "her other session's token too"
        );
        assert!(harness.works(&bob.access_token).await);
    }

    #[tokio::test]
    async fn fails_while_the_list_of_revoked_tokens_cannot_answer() {
        let revocation =
            TokenRevocationService::new(Arc::new(UnreachableRevokedTokens), REQUEST_TIMEOUT);

        let err = revocation.revoke_user(Uuid::now_v7()).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
    }

    #[tokio::test]
    async fn a_token_that_a_refresh_under_way_issues_is_refused_until_it_expires() {
        // Two minutes: longer than the minute the list keeps past a token's
        // longest life.
        let request_timeout = Duration::from_secs(120);
        let harness = Harness::new();
        let ada = harness.sign_up("ada@example.com").await;
        let bob = harness.sign_up("bob@example.com").await;
        let revocations = Arc::new(NotedRevocations::new(harness.ports().revoked_tokens));
        let revocation = TokenRevocationService::new(revocations.clone(), request_timeout);

        // Listed at the harness's time. Her account goes a minute later, and
        // a refresh that was past its check of it issues its token as late
        // as a request may, to live as long as a token may.
        revocation.revoke_user(ada.user_id).await.unwrap();
        let issued_at =
            harness.now() + TimeDelta::minutes(1) + TimeDelta::from_std(request_timeout).unwrap();
        let expires = issued_at + MAX_ACCESS_TOKEN_TTL;
        let late = |user| AccessClaims {
            subject: Subject::User(user),
            session: Some(SessionId::new()),
            issued_at,
            expires_at: expires,
        };

        assert!(!harness.works(&harness.sign(&late(ada.user_id))).await);
        assert!(harness.works(&harness.sign(&late(bob.user_id))).await);
        let noted = revocations.principals();
        let [(principal, kept_for)] = noted[..] else {
            panic!("one revocation: {noted:?}");
        };
        assert_eq!(principal, ada.user_id);
        let kept_until = harness.now() + kept_for;
        assert!(
            kept_until >= expires,
            "the entry alone refuses the token until it has expired: kept until \
             {kept_until}, expires at {expires}"
        );
    }
}
