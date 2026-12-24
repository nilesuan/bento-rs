use std::sync::Arc;

use identity_domain::{RefreshTokenRepository, RefreshTokenState, TokenHash, jobs::RevocationFlow};
use kernel::{AppError, Clock};

use crate::{
    IdentityPorts,
    refresh_tokens::{USED_BEFORE, log_used_twice},
    revocations::SessionRevocations,
};

/// Ends the session a refresh token belongs to: its refresh tokens, and
/// its access tokens, which stop working at once (ADR 0026). Unknown tokens
/// are ignored, so signing out twice is fine. A token deleted once its
/// retention period passed is unknown too (ADR 0039): signing out with it
/// ends nothing, even while its session goes on with a newer token.
///
/// A token that was used before ends its session as any other does, and is
/// logged as it is at a refresh, since someone may have a copy of it: once
/// a thief has refreshed, the token that the user still has is a used one
/// (ADR 0133).
///
/// The refresh tokens first, which need only the database: while the list
/// of revoked tokens cannot answer, the session can no longer refresh, the
/// client is told to try again (500), and a job lists its access tokens
/// once the list answers (ADR 0093). Signing out again, with any of the
/// session's refresh tokens, lists them at once, and while the list still
/// refuses, answers 500 again but queues no other job: only the sign-out
/// that ended the session queues one, so that a client that tries again,
/// and again, adds none.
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
        let Some(token) = self
            .refresh_tokens
            .find(&TokenHash::of(refresh_token))
            .await?
        else {
            return Ok(());
        };
        let now = self.clock.now();
        // Read before the change: a token of a session that has ended is
        // revoked, as each of its tokens is.
        let found = token.state(now);
        let ended = self
            .refresh_tokens
            .revoke_session(token.session_id(), now)
            .await;
        if found == RefreshTokenState::Used {
            log_used_twice(RevocationFlow::SignOut.as_str(), USED_BEFORE, &ended);
        }
        ended?;
        let sessions = [token.session_id()];
        if found == RefreshTokenState::Revoked {
            // By an earlier sign-out, or another flow, which listed its
            // access tokens or queued a job that lists them.
            return self.revocations.list_again(&sessions).await;
        }
        self.revocations
            .revoke(RevocationFlow::SignOut, token.user_id(), &sessions)
            .await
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
    async fn signing_out_again_with_a_token_that_was_not_used_logs_nothing() {
        let harness = Harness::new();
        let session = harness.sign_up("ada@example.com").await;
        let traced = TracedWarnings::start();

        for _ in 0..2 {
            let signed_out = harness.accounts.sign_out.execute(&session.refresh_token);
            signed_out.await.unwrap();
        }

        assert_eq!(traced.events(), []);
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

    #[tokio::test]
    async fn signing_out_again_while_the_list_refuses_tries_it_at_once_and_queues_no_other_job() {
        let harness = Harness::new();
        let first = harness.sign_up("ada@example.com").await;
        let next = harness
            .accounts
            .refresh_session
            .execute(&first.refresh_token)
            .await
            .unwrap();
        let list = harness.refusing_writes();
        let refusing = harness.with_revoked_tokens(list.clone());
        let sign_out = &refusing.accounts().unwrap().sign_out;

        // A client that tries again, and again, with the same token or
        // another of the session's.
        for token in [
            &first.refresh_token,
            &first.refresh_token,
            &next.refresh_token,
        ] {
            let refused = sign_out.execute(token).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Internal, "a 500 each time");
        }

        assert_eq!(list.sessions().len(), 3, "each tried the list at once");
        let queued = harness.revocations_to_list();
        let [job] = &queued[..] else {
            panic!("one job, for the sign-out that ended the session: {queued:?}");
        };
        assert_eq!(job.flow, "sign_out");
        assert!(harness.works(&next.access_token).await, "not listed yet");

        harness.run_listing_jobs().await;

        assert!(!harness.works(&first.access_token).await);
        assert!(!harness.works(&next.access_token).await);
    }
}
