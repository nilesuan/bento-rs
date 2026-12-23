use std::{error::Error as _, sync::Arc};

use identity_domain::{
    RevokedTokens, SessionId,
    jobs::{LIST_REVOKED_TOKENS, RevocationFlow, RevocationToList},
};
use kernel::{AppError, Clock, Jobs, NewJob, Timestamp};
use uuid::Uuid;

use crate::{IdentityPorts, sessions::REVOCATION_TTL};

/// The most sessions that one `identity:ListRevokedTokens` job carries: at
/// some 40 bytes each, its payload stays well within the 64 KiB that a job
/// may carry. A password reset that ends more queues one job for each 500.
const SESSIONS_PER_JOB: usize = 500;

/// Lists the access tokens of the sessions that a flow ended, and when the
/// list of revoked tokens cannot, as when its server refuses the list's
/// script, queues an `identity:ListRevokedTokens` job that lists them once
/// it can ([`ListRevokedTokens`](crate::ListRevokedTokens), ADR 0093).
#[derive(Clone)]
pub(crate) struct SessionRevocations {
    revoked: Arc<dyn RevokedTokens>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl SessionRevocations {
    pub(crate) fn new(ports: &IdentityPorts) -> Self {
        Self {
            revoked: ports.revoked_tokens.clone(),
            jobs: ports.jobs.clone(),
            clock: ports.clock.clone(),
        }
    }

    /// Refuses the access tokens of `sessions`, which `flow` ended for
    /// `principal`, for as long as a revocation is kept. When the list
    /// fails, queues a job that lists them for what is left of that time
    /// from the failure, logs that their tokens work until then, and
    /// returns the list's error all the same: the request fails as it did,
    /// since the tokens still work.
    ///
    /// Only for sessions that the flow's own change ended. A flow that
    /// finds them ended already, as when a client tries again, calls
    /// [`list_again`](Self::list_again) instead, so that a client that
    /// tries again, and again, while the list refuses queues no job each
    /// time.
    pub(crate) async fn revoke(
        &self,
        flow: RevocationFlow,
        principal: Uuid,
        sessions: &[SessionId],
    ) -> Result<(), AppError> {
        if sessions.is_empty() {
            return Ok(());
        }
        let Err(err) = self.revoked.revoke_sessions(sessions, REVOCATION_TTL).await else {
            return Ok(());
        };
        // A revocation's time from now, as the write failed: the entries
        // would have been written by then. Not from when the flow began,
        // which may be minutes before, as a password reset hashes the new
        // password first: a token that a refresh issued meanwhile, before
        // the flow ended its session, expires a minute before `until` at
        // the latest.
        let until = self
            .clock
            .now()
            .checked_add_signed(REVOCATION_TTL)
            .unwrap_or(Timestamp::MAX);
        for sessions in sessions.chunks(SESSIONS_PER_JOB) {
            self.list_later(flow, principal, sessions, until).await;
        }
        Err(err)
    }

    /// Refuses again the access tokens of `sessions`, which an earlier call
    /// ended: that call listed them, or queued a job that lists them, unless
    /// no job could be queued either, or it stopped between its change and
    /// the list. Tries the list at once, for as long as a revocation is
    /// kept, and returns its error when it fails, but queues nothing.
    pub(crate) async fn list_again(&self, sessions: &[SessionId]) -> Result<(), AppError> {
        if sessions.is_empty() {
            return Ok(());
        }
        self.revoked.revoke_sessions(sessions, REVOCATION_TTL).await
    }

    /// Queues a job that lists `sessions` until `until`, and logs that
    /// their tokens work until it does: ids, the flow and the job, never a
    /// token or a secret.
    async fn list_later(
        &self,
        flow: RevocationFlow,
        principal: Uuid,
        sessions: &[SessionId],
        until: Timestamp,
    ) {
        let revocation = RevocationToList {
            flow: flow.as_str().to_owned(),
            principal,
            sessions: sessions.iter().map(|session| session.as_uuid()).collect(),
            until,
        };
        let queued = match NewJob::new(LIST_REVOKED_TOKENS, &revocation) {
            Ok(job) => self.jobs.enqueue(job).await,
            Err(err) => Err(err),
        };
        match queued {
            Ok(job) => tracing::warn!(
                flow = flow.as_str(),
                principal = %principal,
                sessions = sessions.len(),
                job.id = %job,
                until = %until,
                "a revocation could not be listed; its access tokens work until a job lists it"
            ),
            Err(err) => tracing::error!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                flow = flow.as_str(),
                principal = %principal,
                sessions = sessions.len(),
                "a revocation could not be listed, nor a job queued to list it: its access \
                 tokens work until they expire, unless it is done again once the list answers"
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use kernel::{ErrorKind, testing::FakeJobs};

    use super::*;
    use crate::testing::{Harness, RefusingWrites, TracedWarnings, UNLISTED};

    fn revocations(harness: &Harness, jobs: Arc<FakeJobs>) -> SessionRevocations {
        SessionRevocations::new(&IdentityPorts {
            revoked_tokens: Arc::new(RefusingWrites(harness.ports().revoked_tokens)),
            jobs,
            ..harness.ports()
        })
    }

    #[tokio::test]
    async fn a_listing_that_fails_queues_jobs_of_at_most_500_sessions_each() {
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());
        let sessions: Vec<SessionId> = (0..501).map(|_| SessionId::new()).collect();
        let traced = TracedWarnings::start();

        let err = revocations(&harness, jobs.clone())
            .revoke(RevocationFlow::PasswordReset, Uuid::now_v7(), &sessions)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        let queued = jobs.enqueued();
        let sizes: Vec<usize> = queued
            .iter()
            .map(|job| {
                kernel::Job::new(Uuid::nil(), job.kind(), job.payload(), 1, harness.now())
                    .payload::<RevocationToList>()
                    .unwrap()
                    .sessions
                    .len()
            })
            .collect();
        assert_eq!(sizes, [500, 1]);
        assert!(
            queued.iter().all(|job| job.payload().len() < 32 * 1024),
            "well within what a job may carry"
        );
        assert_eq!(traced.saying(UNLISTED).len(), 2, "one event for each job");
    }

    #[tokio::test]
    async fn nothing_to_list_queues_nothing() {
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());

        revocations(&harness, jobs.clone())
            .revoke(RevocationFlow::PasswordReset, Uuid::now_v7(), &[])
            .await
            .unwrap();

        assert_eq!(jobs.enqueued(), []);
    }

    #[tokio::test]
    async fn when_no_job_can_be_queued_either_an_error_says_the_tokens_work_until_they_expire() {
        let harness = Harness::new();
        let session = SessionId::new();
        let traced = TracedWarnings::start();

        let err = SessionRevocations::new(&IdentityPorts {
            revoked_tokens: Arc::new(RefusingWrites(harness.ports().revoked_tokens)),
            jobs: Arc::new(FakeJobs::down()),
            ..harness.ports()
        })
        .revoke(RevocationFlow::SignOut, Uuid::now_v7(), &[session])
        .await
        .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "the list's error, a 500");
        assert!(err.to_string().contains("NOPERM") || format!("{err:?}").contains("NOPERM"));
        let events = traced.events();
        let [event] = &events[..] else {
            panic!("one event: {events:?}");
        };
        assert_eq!(event.level, tracing::Level::ERROR);
        assert!(
            event
                .message
                .starts_with("a revocation could not be listed, nor a job queued to list it"),
            "{event:?}"
        );
        assert_eq!(event.fields["flow"], "sign_out");
    }
}
