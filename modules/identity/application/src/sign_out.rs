use std::sync::Arc;

use identity_domain::{RefreshTokenRepository, TokenHash, jobs::RevocationFlow};
use kernel::{AppError, Clock};

use crate::{IdentityPorts, revocations::SessionRevocations};

/// Ends the session a refresh token belongs to: its refresh tokens, and
/// its access tokens, which stop working at once (ADR 0026). Unknown tokens
/// are ignored, so signing out twice is fine. A token deleted once its
/// retention period passed is unknown too (ADR 0039): signing out with it
/// ends nothing, even while its session goes on with a newer token.
///
/// The refresh tokens first, which need only the database: while the list
/// of revoked tokens cannot answer, the session can no longer refresh, the
/// client is told to try again (500), and a job lists its access tokens
/// once the list answers (ADR 0093). Signing out again, with any of the
/// session's refresh tokens, lists them at once.
#[derive(Clone)]
pub struct SignOut {
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    revocations: SessionRevocations,
    clock: Arc<dyn Clock>,
}

impl SignOut {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            refresh_tokens: ports.refresh_tokens.clone(),
            revocations: SessionRevocations::new(ports),
            clock: ports.clock.clone(),
        }
    }

    pub async fn execute(&self, refresh_token: &str) -> Result<(), AppError> {
        if let Some(token) = self
            .refresh_tokens
            .find(&TokenHash::of(refresh_token))
            .await?
        {
            let now = self.clock.now();
            self.refresh_tokens
                .revoke_session(token.session_id(), now)
                .await?;
            self.revocations
                .revoke(
                    RevocationFlow::SignOut,
                    token.user_id(),
                    &[token.session_id()],
                    now,
                )
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::jobs::RevocationToList;
    use kernel::ErrorKind;

    use crate::{
        sessions::REVOCATION_TTL,
        testing::{Harness, PASSWORD, TracedWarnings, UNLISTED},
    };

    #[tokio::test]
    async fn signing_out_ends_the_session_and_can_be_repeated() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let refreshed = harness
            .accounts
            .refresh_session
            .execute(&session.refresh_token)
            .await
            .unwrap();
        let elsewhere = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();

        // Any token of the session ends all of it.
        harness
            .accounts
            .sign_out
            .execute(&session.refresh_token)
            .await
            .unwrap();
        harness.accounts.sign_out.execute("made up").await.unwrap();

        let err = harness
            .accounts
            .refresh_session
            .execute(&refreshed.refresh_token)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "identity.invalid_refresh_token");
        // Its access tokens stop at once, not when they expire.
        assert!(!harness.works(&session.access_token).await);
        assert!(!harness.works(&refreshed.access_token).await);
        assert!(
            harness.works(&elsewhere.access_token).await,
            "another session goes on"
        );
    }

    #[tokio::test]
    async fn signing_out_while_the_list_cannot_answer_ends_the_session_and_can_be_finished() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;

        let unreachable = harness.with_revocations_unreachable();
        let outage = unreachable.accounts().unwrap();

        let failed = outage.sign_out.execute(&session.refresh_token).await;

        assert!(failed.is_err(), "the client is told to try again");
        assert!(
            outage
                .refresh_session
                .execute(&session.refresh_token)
                .await
                .is_err(),
            "the session no longer refreshes"
        );
        assert!(harness.works(&session.access_token).await, "not listed yet");

        harness
            .accounts
            .sign_out
            .execute(&session.refresh_token)
            .await
            .unwrap();
        assert!(!harness.works(&session.access_token).await);
    }

    #[tokio::test]
    async fn signing_out_while_the_list_refuses_queues_a_job_that_lists_the_session_once_it_answers()
     {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let elsewhere = harness.sign_in("ada@example.com", PASSWORD).await.unwrap();
        let traced = TracedWarnings::start();

        let refused = harness
            .with_revocations_refused()
            .accounts()
            .unwrap()
            .sign_out
            .execute(&session.refresh_token)
            .await
            .unwrap_err();

        assert_eq!(refused.kind(), ErrorKind::Internal, "a 500, as before");
        assert!(harness.works(&session.access_token).await, "not listed yet");
        assert_eq!(
            harness.revocations_to_list(),
            [RevocationToList {
                flow: "sign_out".to_owned(),
                principal: session.user_id,
                sessions: vec![harness.session_of(&session.access_token)],
                until: harness.now() + REVOCATION_TTL,
            }],
            "one job, with ids and the time its entry would have lasted until"
        );
        let logged = traced.saying(UNLISTED);
        let [event] = &logged[..] else {
            panic!("one event: {:?}", traced.events());
        };
        assert_eq!(event.level, tracing::Level::WARN);
        assert_eq!(event.fields["flow"], "sign_out");
        assert_eq!(event.fields["principal"], session.user_id.to_string());
        assert!(event.fields.contains_key("job.id"), "{event:?}");
        for secret in [
            &session.refresh_token,
            &session.access_token,
            "ada@example.com",
        ] {
            assert!(!event.text().contains(secret), "{event:?}");
        }

        // Once the list answers, a worker runs the job: no second sign-out.
        harness.run_listing_jobs().await;

        assert!(!harness.works(&session.access_token).await);
        assert!(
            harness.works(&elsewhere.access_token).await,
            "another session goes on"
        );
    }
}
