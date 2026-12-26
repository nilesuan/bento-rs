use std::sync::Arc;

use async_trait::async_trait;
use identity_domain::{RevokedTokens, SessionId, jobs::RevocationToList, late_listing_ms};
use kernel::{AppError, Clock, Job, JobHandler, TimeDelta};

use crate::sessions::REVOCATION_TTL;

/// Runs `identity:ListRevokedTokens` jobs, which a sign-out, of one session
/// or of every other, a reused refresh token, a password reset, a change of
/// password or the revocation of a client secret queues when the list of
/// revoked tokens cannot list the access tokens of the sessions it ended
/// (ADR 0093).
///
/// Lists them for what is left of a revocation's time from when the flow
/// failed to list them, as a try reads it once it begins, and never for
/// more than a revocation is kept, whatever the payload says. Each entry's
/// time runs from its own write, so on a slow server an entry that a try
/// writes late outlasts that time by as long as the try took to reach it:
/// about 50 seconds at most, for the 100 sessions that a job carries at
/// most, at the cache's timeout, half a second a command. It outlasts it,
/// too, by however far the worker's clock is behind the clock of the
/// instance that queued the job, since that time is set on the one and
/// what is left of it read on the other. Neither refuses more tokens: the
/// sessions have ended, and issue none. Like every
/// listing, it keeps the later end of an entry that is listed already
/// (ADR 0074), so running it twice, or after the flow was done again, does
/// no harm. While the list still fails, the try fails, and the job is tried
/// again. Once that time has passed, every token that the entries would
/// refuse has expired: the next try, up to an hour later, since the tries
/// are then up to an hour apart, succeeds without writing, so the job ends
/// and leaves no dead job.
///
/// Only the system runs it, for a revocation that its flow made, so it asks
/// no authorizer (ADR 0033).
#[derive(Clone)]
pub struct ListRevokedTokens {
    revoked: Arc<dyn RevokedTokens>,
    clock: Arc<dyn Clock>,
}

impl ListRevokedTokens {
    pub fn new(revoked: Arc<dyn RevokedTokens>, clock: Arc<dyn Clock>) -> Self {
        Self { revoked, clock }
    }
}

#[async_trait]
impl JobHandler for ListRevokedTokens {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let revocation: RevocationToList = job.payload()?;
        // In whole milliseconds, rounded towards zero: never longer than
        // what is left.
        let left = (revocation.until - self.clock.now()).num_milliseconds();
        let Some(listed) = late_listing_ms(left, REVOCATION_TTL.num_milliseconds()) else {
            tracing::warn!(
                job.id = %job.id(),
                flow = %revocation.flow,
                principal = %revocation.principal,
                "a revocation could not be listed before its access tokens expired; \
                 nothing is left to list"
            );
            return Ok(());
        };
        let sessions: Vec<SessionId> = revocation
            .sessions
            .iter()
            .copied()
            .map(SessionId::from_uuid)
            .collect();
        self.revoked
            .revoke_sessions(&sessions, TimeDelta::milliseconds(listed))
            .await?;
        tracing::info!(
            job.id = %job.id(),
            flow = %revocation.flow,
            principal = %revocation.principal,
            sessions = sessions.len(),
            "a revocation that could not be listed is listed: its access tokens are refused"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::jobs::LIST_REVOKED_TOKENS;
    use identity_infrastructure::InMemoryRevokedTokens;
    use kernel::{ErrorKind, FixedClock, Timestamp};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{NotedRevocations, RefusingWrites};

    /// When the job runs, in these tests.
    const NOW: &str = "2026-12-23T01:00:00Z";

    fn now() -> Timestamp {
        NOW.parse().unwrap()
    }

    /// A try of a job that lists `sessions` until `until`.
    fn job(sessions: &[Uuid], until: Timestamp) -> Job {
        let payload = serde_json::json!({
            "flow": "sign_out",
            "principal": Uuid::now_v7(),
            "sessions": sessions,
            "until": until,
        });
        Job::new(
            Uuid::now_v7(),
            LIST_REVOKED_TOKENS,
            payload.to_string(),
            1,
            now(),
        )
    }

    fn handler(revoked: Arc<dyn RevokedTokens>) -> ListRevokedTokens {
        ListRevokedTokens::new(revoked, Arc::new(FixedClock(now())))
    }

    /// Whether a token of `session`, issued just before the job ran, is
    /// refused.
    async fn refused(revoked: &dyn RevokedTokens, session: Uuid) -> bool {
        revoked
            .is_revoked(
                Uuid::now_v7(),
                Some(SessionId::from_uuid(session)),
                now() - TimeDelta::minutes(1),
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn lists_the_sessions_for_what_is_left_of_their_time_and_does_no_harm_twice() {
        let list = Arc::new(InMemoryRevokedTokens::default());
        let noted = Arc::new(NotedRevocations::new(list.clone()));
        let (ended, other) = (Uuid::now_v7(), Uuid::now_v7());
        let run = job(&[ended], now() + TimeDelta::minutes(10));

        handler(noted.clone()).handle(&run).await.unwrap();
        handler(noted.clone()).handle(&run).await.unwrap();

        assert!(refused(&*list, ended).await);
        assert!(!refused(&*list, other).await, "only its sessions");
        let listed = noted.sessions();
        assert_eq!(listed.len(), 2, "{listed:?}");
        for (sessions, ttl) in listed {
            assert_eq!(sessions, [SessionId::from_uuid(ended)]);
            assert_eq!(ttl, TimeDelta::minutes(10), "what is left, no more");
        }
    }

    #[tokio::test]
    async fn never_lists_for_longer_than_a_revocation_is_kept() {
        let noted = Arc::new(NotedRevocations::new(Arc::new(
            InMemoryRevokedTokens::default(),
        )));

        // Queued by an instance whose clock is a day ahead.
        handler(noted.clone())
            .handle(&job(&[Uuid::now_v7()], now() + TimeDelta::days(1)))
            .await
            .unwrap();

        let [(_, ttl)] = noted.sessions()[..] else {
            panic!("one listing: {:?}", noted.sessions());
        };
        assert_eq!(ttl, REVOCATION_TTL);
    }

    #[tokio::test]
    async fn once_the_time_has_passed_it_succeeds_without_writing() {
        let list = Arc::new(InMemoryRevokedTokens::default());
        let noted = Arc::new(NotedRevocations::new(list.clone()));
        let session = Uuid::now_v7();

        for until in [now(), now() - TimeDelta::seconds(1)] {
            handler(noted.clone())
                .handle(&job(&[session], until))
                .await
                .unwrap();
        }
        // Even while the list still refuses: nothing is left to list.
        handler(Arc::new(RefusingWrites(list.clone())))
            .handle(&job(&[session], now()))
            .await
            .unwrap();

        assert_eq!(noted.sessions(), [], "nothing written");
        assert!(!refused(&*list, session).await);
    }

    #[tokio::test]
    async fn fails_to_be_tried_again_while_the_list_still_refuses() {
        let list = Arc::new(InMemoryRevokedTokens::default());
        let session = Uuid::now_v7();
        let run = job(&[session], now() + TimeDelta::minutes(30));

        let err = handler(Arc::new(RefusingWrites(list.clone())))
            .handle(&run)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "tried again");
        assert!(!refused(&*list, session).await);

        // The next try, once the list answers.
        handler(list.clone()).handle(&run).await.unwrap();

        assert!(refused(&*list, session).await);
    }

    #[tokio::test]
    async fn a_payload_that_cannot_be_read_is_never_tried_again() {
        let run = Job::new(
            Uuid::now_v7(),
            LIST_REVOKED_TOKENS,
            r#"{"sessions":"all"}"#,
            1,
            now(),
        );

        let err = handler(Arc::new(InMemoryRevokedTokens::default()))
            .handle(&run)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "job.invalid_payload");
    }
}
