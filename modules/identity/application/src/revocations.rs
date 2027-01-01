use std::{error::Error as _, sync::Arc};

use identity_domain::{
    RevokedTokens, SessionId,
    jobs::{
        LIST_REVOKED_TOKENS, LISTING_BUDGET, RevocationFlow, RevocationToList, SESSIONS_PER_JOB,
        SESSIONS_PER_LISTING,
    },
};
use kernel::{AppError, Clock, Jobs, NewJob, TimeDelta, Timestamp};
use uuid::Uuid;

use crate::{IdentityPorts, sessions::REVOCATION_TTL};

/// Lists the access tokens of the sessions that a flow ended, and when the
/// list of revoked tokens cannot, as when its server refuses the list's
/// script, or cannot within [`LISTING_BUDGET`], as when it answers slowly,
/// queues an `identity:ListRevokedTokens` job that lists them once it can
/// ([`ListRevokedTokens`](crate::ListRevokedTokens), ADR 0093).
#[derive(Clone)]
pub(crate) struct SessionRevocations {
    revoked: Arc<dyn RevokedTokens>,
    jobs: Arc<dyn Jobs>,
    clock: Arc<dyn Clock>,
}

impl SessionRevocations {
    pub(crate) fn new(ports: &IdentityPorts) -> Self {
        Self::on(
            ports.revoked_tokens.clone(),
            ports.jobs.clone(),
            ports.clock.clone(),
        )
    }

    /// Those of a flow that runs whoever keeps the accounts, and so has none
    /// of the other ports.
    pub(crate) fn on(
        revoked: Arc<dyn RevokedTokens>,
        jobs: Arc<dyn Jobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            revoked,
            jobs,
            clock,
        }
    }

    /// Refuses the access tokens of `sessions`, which `flow` ended for
    /// `principal`, for as long as a revocation is kept, as
    /// [`list`](Self::list) lists them. When the list fails, or
    /// [`LISTING_BUDGET`] runs out first, queues jobs that list the
    /// sessions it has not listed for what is left of that time from then,
    /// logs that their tokens work until then, and returns the list's
    /// error, or one that says the time ran out, all the same: the request
    /// fails as it did, since the tokens still work.
    ///
    /// A caller dropped before this returns, as a request is when its
    /// client disconnects, it times out or its instance stops, may leave
    /// sessions neither listed nor queued, and nothing logged: their tokens
    /// then work until they expire, unless the flow is done again once the
    /// list answers.
    ///
    /// Only for sessions that the flow's own change ended, but for a
    /// password reset, a change of password and a corrected address, which
    /// pass every session that issued a token in the last hour and a minute,
    /// ended before or not, as they cannot tell which they ended. None is done
    /// again and again: a reset's link works once, changes are limited (ADR
    /// 0038), each ending the session that the last began, and an operator
    /// corrects an address by hand. A session that the flow
    /// found still going counts as ended by it, even if another request
    /// ended it at the same moment: that request may be dropped, as above,
    /// before it lists the session, and a client that tries again queues no
    /// job. Any other flow that finds them ended already, as when a client
    /// tries again, calls [`list_again`](Self::list_again) instead, or
    /// [`revoke_and_list_again`](Self::revoke_and_list_again) if it ended
    /// some and found others, so that a client that tries again, and again,
    /// while the list refuses queues no job each time.
    pub(crate) async fn revoke(
        &self,
        flow: RevocationFlow,
        principal: Uuid,
        sessions: &[SessionId],
    ) -> Result<(), AppError> {
        self.revoke_and_list_again(flow, principal, sessions, &[])
            .await
    }

    /// Refuses the access tokens of the sessions that `flow` `ended`, as
    /// [`revoke`](Self::revoke) does, and then, in what is left of the same
    /// [`LISTING_BUDGET`], those of the sessions that it found
    /// `ended_before`. Fails when it could not list them all, having queued
    /// jobs for the rest of both.
    ///
    /// The call that ended those before listed them, or queued jobs that
    /// do, unless it was dropped first. Calls made after it may never list
    /// them all either: on a slow list, each lists the same first sessions
    /// until its time runs out. So the rest get jobs here too, each unique
    /// by the sessions that it lists (ADR 0086): while one waits or runs, a
    /// call made again queues no other for them.
    pub(crate) async fn revoke_and_list_again(
        &self,
        flow: RevocationFlow,
        principal: Uuid,
        ended: &[SessionId],
        ended_before: &[SessionId],
    ) -> Result<(), AppError> {
        // In one order, whatever order the store returned them in, so that
        // a call made again makes the same groups of them below.
        let mut ended_before = ended_before.to_vec();
        ended_before.sort_unstable_by_key(|session| session.as_uuid());
        let sessions = [ended, &ended_before].concat();
        let Err((unlisted, err)) = self.list(&sessions).await else {
            return Ok(());
        };
        let listed = sessions.len() - unlisted.len();
        // A revocation's time from now, as the write failed, or the time
        // ran out: the entries would have been written by then. Not from
        // when the flow began, which may be minutes before, as a password
        // reset hashes the new password first: a token that a refresh
        // issued meanwhile, before the flow ended its session, expires a
        // minute before `until` at the latest.
        let until = self
            .clock
            .now()
            .checked_add_signed(REVOCATION_TTL)
            .unwrap_or(Timestamp::MAX);
        let unlisted = ended.get(listed..).unwrap_or_default();
        for sessions in unlisted.chunks(SESSIONS_PER_JOB) {
            self.list_later(flow, principal, sessions, until, None)
                .await;
        }
        // Whole groups, though this call may have listed the first sessions
        // of one: a call made again may list more of them, or fewer, and
        // asks for the same jobs.
        let listed_before = listed.saturating_sub(ended.len());
        for sessions in ended_before
            .chunks(SESSIONS_PER_JOB)
            .skip(listed_before / SESSIONS_PER_JOB)
        {
            self.list_later(flow, principal, sessions, until, Some(key_of(sessions)))
                .await;
        }
        Err(err)
    }

    /// Refuses again the access tokens of `sessions`, which an earlier call
    /// ended: that call listed them, or queued a job that lists them, unless
    /// no job could be queued either, or it was dropped between its change
    /// and the job. Tries the list at once, for as long as a revocation is
    /// kept, as [`list`](Self::list) lists, and returns its error when it
    /// fails, or one when [`LISTING_BUDGET`] runs out first, but queues
    /// nothing.
    pub(crate) async fn list_again(&self, sessions: &[SessionId]) -> Result<(), AppError> {
        self.list(sessions).await.map_err(|(_, err)| err)
    }

    /// Lists `sessions` for as long as a revocation is kept,
    /// [`SESSIONS_PER_LISTING`] at a time, and reads the clock between
    /// two: once [`LISTING_BUDGET`] has passed since it began, it lists no
    /// more, so that a list that answers each command in time, but slowly,
    /// cannot keep the request listing until its timeout drops it. When
    /// the list fails, or the time runs out with sessions left, returns
    /// those it has not listed, the ones that failed included, with the
    /// list's error, or one that says the time ran out.
    async fn list<'a>(&self, sessions: &'a [SessionId]) -> Result<(), (&'a [SessionId], AppError)> {
        let began = self.clock.now();
        let mut rest = sessions;
        while !rest.is_empty() {
            let (these, after) = rest.split_at(rest.len().min(SESSIONS_PER_LISTING));
            if let Err(err) = self.revoked.revoke_sessions(these, REVOCATION_TTL).await {
                return Err((rest, err));
            }
            rest = after;
            if rest.is_empty() {
                break;
            }
            let spent = self.clock.now() - began;
            if spent >= LISTING_BUDGET {
                return Err((
                    rest,
                    out_of_time(sessions.len() - rest.len(), sessions.len(), spent),
                ));
            }
        }
        Ok(())
    }

    /// Queues a job that lists `sessions` until `until`, and logs that
    /// their tokens work until it does: ids, the flow and the job, never a
    /// token or a secret. A job with a `key` is unique by it: while one
    /// that has it waits or runs, queues no other, and logs the id of that
    /// one.
    async fn list_later(
        &self,
        flow: RevocationFlow,
        principal: Uuid,
        sessions: &[SessionId],
        until: Timestamp,
        key: Option<String>,
    ) {
        let revocation = RevocationToList {
            flow: flow.as_str().to_owned(),
            principal,
            sessions: sessions.iter().map(|session| session.as_uuid()).collect(),
            until,
        };
        let job = NewJob::new(LIST_REVOKED_TOKENS, &revocation).map(|job| match key {
            Some(key) => job.unique_by(key),
            None => job,
        });
        let queued = match job {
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

/// What a job that lists `sessions` is unique by: their ids, so that the
/// job that holds the key lists each of them.
fn key_of(sessions: &[SessionId]) -> String {
    let ids: Vec<String> = sessions
        .iter()
        .map(|session| session.as_uuid().to_string())
        .collect();
    ids.join(",")
}

/// What a listing that [`LISTING_BUDGET`] stopped returns, once it has
/// listed `listed` of `total` sessions in `spent`: a 500, as when the list
/// fails.
fn out_of_time(listed: usize, total: usize, spent: TimeDelta) -> AppError {
    AppError::internal(format!(
        "the list of revoked tokens listed {listed} of {total} sessions in {spent}, past the \
         {LISTING_BUDGET} that a request lists for"
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use kernel::{ErrorKind, testing::FakeJobs};

    use super::*;
    use crate::testing::{
        Harness, MovingClock, NotedRevocations, RefusingWrites, TracedWarnings, UNLISTED,
    };

    fn revocations(harness: &Harness, jobs: Arc<FakeJobs>) -> SessionRevocations {
        SessionRevocations::new(&IdentityPorts {
            revoked_tokens: Arc::new(RefusingWrites(harness.ports().revoked_tokens)),
            jobs,
            ..harness.ports()
        })
    }

    /// A server that is slow but answers each command within the cache's
    /// timeout, half a second: 450 milliseconds a session.
    const SLOW: TimeDelta = TimeDelta::milliseconds(450);

    /// A list on a server that answers each session that it lists
    /// `per_session` later on `clock`, which it moves on, as the command
    /// that each session takes in Redis would, and that refuses once it
    /// has answered `answers` calls. It passes the calls it answers on to
    /// `inner`.
    struct SlowList {
        inner: Arc<dyn RevokedTokens>,
        clock: Arc<MovingClock>,
        per_session: TimeDelta,
        answers: Mutex<usize>,
    }

    #[async_trait]
    impl RevokedTokens for SlowList {
        async fn begin(&self) -> Result<(), AppError> {
            self.inner.begin().await
        }

        async fn revoke_sessions(
            &self,
            sessions: &[SessionId],
            ttl: TimeDelta,
        ) -> Result<(), AppError> {
            for _ in sessions {
                self.clock.advance(self.per_session);
            }
            let answered = {
                let mut left = self
                    .answers
                    .lock()
                    .expect("no test panics while it holds the count");
                let answered = *left > 0;
                *left = left.saturating_sub(1);
                answered
            };
            if !answered {
                return RefusingWrites(self.inner.clone())
                    .revoke_sessions(sessions, ttl)
                    .await;
            }
            self.inner.revoke_sessions(sessions, ttl).await
        }

        async fn revoke_principal(&self, _: Uuid, _: TimeDelta) -> Result<(), AppError> {
            unreachable!("a flow lists sessions")
        }

        async fn is_revoked(
            &self,
            principal: Uuid,
            session: Option<SessionId>,
            issued_at: Timestamp,
        ) -> Result<bool, AppError> {
            self.inner.is_revoked(principal, session, issued_at).await
        }

        async fn delete_expired(&self, _: u32) -> Result<u64, AppError> {
            unreachable!("a flow deletes no entry")
        }
    }

    /// Revocations on a [`SlowList`] that answers each session `per_session`
    /// later, and `answers` calls, on a clock of their own that starts at
    /// the harness's time; `listed` notes each call that it answers.
    struct Slow {
        revocations: SessionRevocations,
        listed: Arc<NotedRevocations>,
    }

    impl Slow {
        fn new(harness: &Harness, jobs: Arc<FakeJobs>, per_session: TimeDelta) -> Self {
            Self::answering(harness, jobs, per_session, usize::MAX)
        }

        fn answering(
            harness: &Harness,
            jobs: Arc<FakeJobs>,
            per_session: TimeDelta,
            answers: usize,
        ) -> Self {
            let clock = Arc::new(MovingClock::at(harness.now()));
            let listed = Arc::new(NotedRevocations::new(harness.ports().revoked_tokens));
            let revocations = SessionRevocations::new(&IdentityPorts {
                revoked_tokens: Arc::new(SlowList {
                    inner: listed.clone(),
                    clock: clock.clone(),
                    per_session,
                    answers: Mutex::new(answers),
                }),
                jobs,
                clock,
                ..harness.ports()
            });
            Self {
                revocations,
                listed,
            }
        }

        /// The sessions of each call that the list answered, in order.
        fn listed(&self) -> Vec<Vec<SessionId>> {
            self.listed
                .sessions()
                .into_iter()
                .map(|(sessions, _)| sessions)
                .collect()
        }
    }

    fn sessions(count: usize) -> Vec<SessionId> {
        (0..count).map(|_| SessionId::new()).collect()
    }

    fn uuids(sessions: &[SessionId]) -> Vec<Uuid> {
        sessions.iter().map(|session| session.as_uuid()).collect()
    }

    fn sessions_of(jobs: &[RevocationToList]) -> Vec<Vec<Uuid>> {
        jobs.iter().map(|job| job.sessions.clone()).collect()
    }

    fn queued(harness: &Harness, jobs: &FakeJobs) -> Vec<RevocationToList> {
        jobs.enqueued()
            .iter()
            .map(|job| {
                kernel::Job::new(Uuid::nil(), job.kind(), job.payload(), 1, harness.now())
                    .payload::<RevocationToList>()
                    .unwrap()
            })
            .collect()
    }

    #[tokio::test]
    async fn a_listing_that_outlasts_its_budget_lists_what_fits_queues_the_rest_and_fails() {
        // 10 sessions at a time, which take 4.5 seconds at this pace: the
        // second 10 start within the budget, at 4.5 seconds, and end past
        // it, at 9.
        assert_eq!(
            (SESSIONS_PER_LISTING, LISTING_BUDGET),
            (10, TimeDelta::seconds(5))
        );
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());
        let slow = Slow::new(&harness, jobs.clone(), SLOW);
        // A password reset of a user with 80 sessions, which take 36
        // seconds at this pace: longer than a request may run, 30 seconds
        // by default.
        let ended = sessions(80);
        let principal = Uuid::now_v7();
        let traced = TracedWarnings::start();

        let err = slow
            .revocations
            .revoke(RevocationFlow::PasswordReset, principal, &ended)
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal, "a 500, as a failed list");
        assert_eq!(
            slow.listed(),
            [ended[..10].to_vec(), ended[10..20].to_vec()]
        );
        let queued = queued(&harness, &jobs);
        let [job] = &queued[..] else {
            panic!("one job: {queued:?}");
        };
        assert_eq!(job.flow, "password_reset");
        assert_eq!(job.principal, principal);
        assert_eq!(job.sessions, uuids(&ended[20..]), "the rest, and only them");
        assert_eq!(
            job.until,
            harness.now() + TimeDelta::seconds(9) + REVOCATION_TTL,
            "a revocation's time from when it stopped listing"
        );
        let logged = traced.saying(UNLISTED);
        let [event] = &logged[..] else {
            panic!("one event: {:?}", traced.events());
        };
        assert_eq!(event.fields["sessions"], "60");
    }

    #[tokio::test]
    async fn a_listing_that_fits_in_its_budget_lists_every_session_and_queues_nothing() {
        // 80 sessions that take 4 seconds; and 20 whose last 10 start
        // within the budget, at 4.5 seconds, though they end past it.
        for (per_session, count) in [(TimeDelta::milliseconds(50), 80), (SLOW, 20)] {
            let harness = Harness::new();
            let jobs = Arc::new(FakeJobs::new());
            let slow = Slow::new(&harness, jobs.clone(), per_session);
            let ended = sessions(count);

            slow.revocations
                .revoke(RevocationFlow::PasswordReset, Uuid::now_v7(), &ended)
                .await
                .unwrap();

            assert_eq!(slow.listed().concat(), ended, "{count} sessions");
            assert_eq!(jobs.enqueued(), [], "{count} sessions");
        }
    }

    #[tokio::test]
    async fn listing_again_stops_at_the_budget_and_queues_nothing() {
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());
        let slow = Slow::new(&harness, jobs.clone(), SLOW);
        let ended = sessions(80);
        let traced = TracedWarnings::start();

        let err = slow.revocations.list_again(&ended).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(slow.listed().concat(), ended[..20]);
        assert_eq!(jobs.enqueued(), []);
        assert_eq!(traced.events(), [], "the request's error says it");
    }

    #[tokio::test]
    async fn a_listing_that_fails_part_way_queues_what_it_has_not_listed() {
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());
        // Answers the first call, then refuses, as a server whose ACL
        // changes under it.
        let slow = Slow::answering(&harness, jobs.clone(), TimeDelta::zero(), 1);
        let ended = sessions(25);

        let err = slow
            .revocations
            .revoke(RevocationFlow::PasswordReset, Uuid::now_v7(), &ended)
            .await
            .unwrap_err();

        assert!(format!("{err:?}").contains("NOPERM"), "the list's error");
        assert_eq!(slow.listed(), [ended[..10].to_vec()]);
        let queued = queued(&harness, &jobs);
        let [job] = &queued[..] else {
            panic!("one job: {queued:?}");
        };
        assert_eq!(job.sessions, uuids(&ended[10..]));
    }

    #[tokio::test]
    async fn sessions_ended_before_are_listed_after_those_just_ended_with_jobs_of_their_own() {
        let (ended, before) = (sessions(15), sessions(15));
        let all = [ended.clone(), before.clone()].concat();
        // The list answers so many calls, of 10 sessions each, then
        // refuses.
        for (answers, jobs_for) in [
            (0, vec![&ended[..], &before[..]]),
            (1, vec![&ended[10..], &before[..]]),
            (2, vec![&before[..]]),
        ] {
            let harness = Harness::new();
            let jobs = Arc::new(FakeJobs::new());
            let slow = Slow::answering(&harness, jobs.clone(), TimeDelta::zero(), answers);

            let err = slow
                .revocations
                .revoke_and_list_again(
                    RevocationFlow::SignOutOthers,
                    Uuid::now_v7(),
                    &ended,
                    &before,
                )
                .await
                .unwrap_err();

            assert_eq!(err.kind(), ErrorKind::Internal);
            assert_eq!(slow.listed().concat(), all[..answers * 10]);
            let expected: Vec<Vec<Uuid>> = jobs_for.into_iter().map(uuids).collect();
            assert_eq!(
                sessions_of(&queued(&harness, &jobs)),
                expected,
                "{answers} calls answered"
            );
        }
    }

    #[tokio::test]
    async fn calls_made_again_on_a_slow_list_queue_one_job_for_the_sessions_they_never_reach() {
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());
        let principal = Uuid::now_v7();
        let mut before = sessions(80);
        let in_order = before.clone();
        let again = async |before: &[SessionId], per_session| {
            let slow = Slow::new(&harness, jobs.clone(), per_session);
            let err = slow
                .revocations
                .revoke_and_list_again(RevocationFlow::SignOutOthers, principal, &[], before)
                .await
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Internal);
            slow.listed().concat()
        };

        // The first 20 at this pace, and the first 10 at half a second
        // each, whatever order the store returns them in.
        assert_eq!(again(&before, SLOW).await, in_order[..20]);
        before.reverse();
        let slower = TimeDelta::milliseconds(500);
        assert_eq!(again(&before, slower).await, in_order[..10]);
        assert_eq!(again(&before, SLOW).await, in_order[..20]);

        let first = queued(&harness, &jobs);
        let [job] = &first[..] else {
            panic!("one job: {first:?}");
        };
        assert_eq!(job.flow, "sign_out_others");
        assert_eq!(job.principal, principal);
        assert_eq!(job.sessions, uuids(&in_order), "each that has ended");

        // One more has ended since: the job that waits does not list it.
        let one_more = [in_order, sessions(1)].concat();
        again(&one_more, SLOW).await;

        assert_eq!(
            sessions_of(&queued(&harness, &jobs)),
            [uuids(&one_more[..80]), uuids(&one_more)]
        );
    }

    #[tokio::test]
    async fn of_many_sessions_ended_before_each_group_not_listed_whole_gets_a_job() {
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());
        let ended = sessions(SESSIONS_PER_JOB);
        let before = sessions(2 * SESSIONS_PER_JOB + 50);
        // Lists those just ended, the first group of the others, and 20
        // sessions of their second.
        let answers = (2 * SESSIONS_PER_JOB + 20) / SESSIONS_PER_LISTING;
        let slow = Slow::answering(&harness, jobs.clone(), TimeDelta::zero(), answers);

        let err = slow
            .revocations
            .revoke_and_list_again(
                RevocationFlow::SignOutOthers,
                Uuid::now_v7(),
                &ended,
                &before,
            )
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        let (_, rest) = before.split_at(SESSIONS_PER_JOB);
        let (second, third) = rest.split_at(SESSIONS_PER_JOB);
        assert_eq!(
            sessions_of(&queued(&harness, &jobs)),
            [uuids(second), uuids(third)]
        );
    }

    #[tokio::test]
    async fn a_listing_that_fails_queues_jobs_of_at_most_sessions_per_job_sessions_each() {
        let harness = Harness::new();
        let jobs = Arc::new(FakeJobs::new());
        let sessions: Vec<SessionId> = (0..=2 * SESSIONS_PER_JOB)
            .map(|_| SessionId::new())
            .collect();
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
        assert_eq!(sizes, [SESSIONS_PER_JOB, SESSIONS_PER_JOB, 1]);
        assert!(
            queued.iter().all(|job| job.payload().len() < 32 * 1024),
            "well within what a job may carry"
        );
        assert_eq!(traced.saying(UNLISTED).len(), 3, "one event for each job");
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
