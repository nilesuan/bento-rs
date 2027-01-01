use std::{error::Error as _, sync::Arc, time::Duration};

use jobs_domain::{
    ClaimedJob, DeadJobRepository, JobCatalog, JobQueue, UNKNOWN_KIND_PATIENCE, UniqueKeys,
    pass_over_delay,
};
use kernel::{AppError, Clock, Job, JobKind, TimeDelta, Timestamp};

use crate::{
    enqueue_job::{refresh, release},
    finish_job::{Death, bury, leaves_its_key},
};

/// How much longer than the longest try a lease lasts: time for a worker
/// to end a try that has timed out.
pub const LEASE_GRACE: Duration = Duration::from_secs(60);

/// How many claims one [`ClaimJobs::execute`] makes at most while each
/// finds only jobs it sets aside.
const MOST_CLAIMS: usize = 10;

/// How long after the first of these claims it may make another. Where the
/// queue or a store answers slowly, each claim takes seconds, and a worker
/// that has not gone round for a minute counts as stuck.
const CLAIMS_AGAIN_WITHIN: TimeDelta = TimeDelta::seconds(3);

/// Claims due jobs for a worker, for one try each.
#[derive(Clone)]
pub struct ClaimJobs {
    queue: Arc<dyn JobQueue>,
    dead: Arc<dyn DeadJobRepository>,
    keys: Arc<dyn UniqueKeys>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

impl ClaimJobs {
    pub fn new(
        queue: Arc<dyn JobQueue>,
        dead: Arc<dyn DeadJobRepository>,
        keys: Arc<dyn UniqueKeys>,
        catalog: Arc<JobCatalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            queue,
            dead,
            keys,
            catalog,
            clock,
        }
    }

    /// Claims up to `limit` due jobs, those due the longest first, and
    /// leases each for one try: for the longest timeout of any kind, and
    /// [`LEASE_GRACE`] more. The jobs of a worker that stops are claimed
    /// again when their leases run out.
    ///
    /// Returns the jobs to run. Others are set aside:
    /// - a job of a kind that this catalog does not hold is passed over,
    ///   untried, for a worker that knows its kind, such as a newer
    ///   release's during a rollout. Once workers have passed it over for
    ///   [`UNKNOWN_KIND_PATIENCE`], as when no running release knows the
    ///   kind, it is kept as a dead job instead;
    /// - a job claimed more often than its kind allows tries, because a
    ///   worker stopped during its last try, is kept as a dead job.
    ///
    /// While a claim finds only jobs that it sets aside, this claims again,
    /// so that jobs it cannot run do not crowd out those it can, unless it
    /// has taken 3 seconds: the worker's next round then goes on. Each claim
    /// leases its jobs from the time it is made, however long setting aside
    /// the jobs of the one before took. The first claim that holds a job to
    /// run is the last: a later one would make that job wait, and could
    /// claim it again once its lease ran out. Its lease covers its try while
    /// keeping the unique keys of its own claim, and setting aside the rest
    /// of it, takes less than [`LEASE_GRACE`].
    ///
    /// A job unique by a key keeps it until [`KEY_HOLD`](jobs_domain::KEY_HOLD)
    /// after its lease ends, and releases it if it is kept as a dead job. If
    /// the store of keys fails, it goes on trying for a few minutes, and a
    /// key that it still could not keep expires when it would have, an hour
    /// after its job was due.
    pub async fn execute(&self, limit: u32) -> Result<Vec<Claim>, AppError> {
        let lease = TimeDelta::from_std(self.catalog.longest_timeout() + LEASE_GRACE)
            .map_err(AppError::internal)?;
        let mut claims = Vec::new();
        if limit == 0 {
            return Ok(claims);
        }
        let started = self.clock.now();
        let mut now = started;
        for _ in 0..MOST_CLAIMS {
            let lease_until = now + lease;
            let claimed = self.queue.claim(now, lease_until, limit).await?;
            if claimed.is_empty() {
                break;
            }
            refresh(
                &*self.keys,
                claimed.iter().map(ClaimedJob::job),
                lease_until,
            )
            .await;
            let mut ended = Vec::new();
            for job in claimed {
                let died = match self.catalog.find(job.job().kind()) {
                    Some(kind) if job.job().attempts() <= kind.max_attempts() => {
                        claims.push(Claim { job, kind });
                        continue;
                    }
                    Some(kind) => self.out_of_tries(&job, kind, now).await,
                    None => self.pass_over(&job, now).await,
                };
                if died {
                    ended.push(job);
                }
            }
            release(&*self.keys, ended.iter().map(ClaimedJob::job)).await;
            now = self.clock.now();
            if !claims.is_empty() || now - started >= CLAIMS_AGAIN_WITHIN {
                break;
            }
        }
        Ok(claims)
    }

    /// Keeps `job` as a dead job: it was claimed again after the last try
    /// its `kind` allows, which never ended. Returns whether its unique key is
    /// to be released.
    async fn out_of_tries(&self, job: &ClaimedJob, kind: JobKind, now: Timestamp) -> bool {
        let before = job
            .job()
            .last_error()
            .map(|error| format!(" The try before it failed: {error}"))
            .unwrap_or_default();
        let reason = format!(
            "out of tries: the last of its {} tries never ended, as when its worker stops.\
             {before}",
            kind.max_attempts()
        );
        self.bury(job, &reason, now).await
    }

    /// Leaves `job`, of a kind that this catalog does not hold, for a worker
    /// that knows the kind, untried. Once workers have passed it over for
    /// [`UNKNOWN_KIND_PATIENCE`], keeps it as a dead job instead. Returns
    /// whether its unique key is to be released.
    async fn pass_over(&self, job: &ClaimedJob, now: Timestamp) -> bool {
        let queued = job.job();
        let since = queued.passed_over_at().unwrap_or(now);
        if now - since >= UNKNOWN_KIND_PATIENCE {
            let reason = format!(
                "for {} hours, workers that do not know the job kind {} passed it over: retry it \
                 once one that knows the kind runs",
                UNKNOWN_KIND_PATIENCE.num_hours(),
                queued.kind()
            );
            return self.bury(job, &reason, now).await;
        }
        let due_at = now + pass_over_delay(now - since);
        match self.queue.pass_over(job, due_at, Some(since)).await {
            Ok(()) if queued.passed_over_at().is_none() => tracing::warn!(
                job.id = %queued.id(),
                job.kind = queued.kind(),
                due_at = %due_at,
                "this release does not know the job's kind, and leaves it for one that does. \
                 It dies if none takes it within a day"
            ),
            Ok(()) => tracing::debug!(
                job.id = %queued.id(),
                job.kind = queued.kind(),
                due_at = %due_at,
                "passed over a job of a kind this release does not know, again"
            ),
            Err(err) => tracing::warn!(
                error = ?err,
                job.id = %queued.id(),
                job.kind = queued.kind(),
                "could not pass over a job of a kind this release does not know; it is claimed \
                 again when its lease runs out"
            ),
        }
        false
    }

    /// Keeps `job` as a dead job, because of `reason`. Returns whether its
    /// unique key is to be released.
    async fn bury(&self, job: &ClaimedJob, reason: &str, now: Timestamp) -> bool {
        let queued = job.job();
        // This claim runs nothing: the job was tried one time fewer.
        let death = Death {
            job,
            tries: queued.attempts().saturating_sub(1),
            error: reason,
            now,
        };
        let ended = bury(&*self.queue, &*self.dead, &self.catalog, death).await;
        match &ended {
            Ok(_) => tracing::error!(
                error = %reason,
                job.id = %queued.id(),
                job.kind = queued.kind(),
                "the job died; an admin can retry it"
            ),
            Err(err) => tracing::error!(
                error = err.source().unwrap_or(err),
                details = ?err,
                job.id = %queued.id(),
                "could not keep a dead job; it will be claimed again"
            ),
        }
        leaves_its_key(&self.catalog, queued.kind(), &ended)
    }
}

/// A job claimed for one try: what the worker gives the handler of its
/// kind, then [`FinishJob`](crate::FinishJob).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub(crate) job: ClaimedJob,
    pub(crate) kind: JobKind,
}

impl Claim {
    pub fn kind(&self) -> JobKind {
        self.kind
    }

    /// The try, as its handler gets it.
    pub fn job(&self) -> Job {
        self.job.to_job(self.kind)
    }

    /// The trace that queued the job, as `framework` wrote it.
    pub fn trace(&self) -> Option<&str> {
        self.job.job().trace()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    };

    use async_trait::async_trait;
    use jobs_domain::{DeadJob, JobId, KEY_HOLD, QueuedJob, UniqueKey};
    use kernel::{Change, FixedClock, NewJob, Page, PageRequest, testing::TracedErrors};

    use super::*;
    use crate::{
        Enqueued,
        testing::{
            DELETE_CONTENT, Jobs, LosesAnswers, SEND_RECEIPT, SEND_SUMMARY, at, enqueue, internal,
        },
    };

    /// Reads `first` once, then `later`: as if setting aside what the first
    /// claim took had taken that long, one write for each job.
    struct Slow {
        read: AtomicBool,
        first: Timestamp,
        later: Timestamp,
    }

    impl Clock for Slow {
        fn now(&self) -> Timestamp {
            if self.read.swap(true, Ordering::SeqCst) {
                self.later
            } else {
                self.first
            }
        }
    }

    /// `ClaimJobs` on `jobs`' queue, with a clock that reads `first`, then
    /// `later`.
    fn slow(jobs: &Jobs, first: Timestamp, later: Timestamp) -> ClaimJobs {
        ClaimJobs::new(
            jobs.queue.clone(),
            jobs.dead.clone(),
            jobs.keys.clone(),
            Arc::new(JobCatalog::new([DELETE_CONTENT, SEND_RECEIPT]).unwrap()),
            Arc::new(Slow {
                read: AtomicBool::new(false),
                first,
                later,
            }),
        )
    }

    /// A store of dead jobs that does not answer.
    struct Down;

    #[async_trait]
    impl DeadJobRepository for Down {
        async fn insert(&self, _: &DeadJob) -> Result<(), AppError> {
            Err(internal("the store did not answer"))
        }

        async fn find(&self, _: JobId) -> Result<Option<DeadJob>, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn list(&self, _: Option<&str>, _: PageRequest) -> Result<Page<DeadJob>, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn count(&self) -> Result<u64, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn delete(&self, _: JobId, _: &Change) -> Result<(), AppError> {
            Err(internal("the store did not answer"))
        }

        async fn forget(&self, _: &DeadJob) -> Result<bool, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn forget_retried(&self, _: &DeadJob, _: &Change) -> Result<bool, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn forget_older(&self, _: &DeadJob) -> Result<u64, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn delete_died_before(
            &self,
            _: Timestamp,
            _: &[&str],
            _: u32,
        ) -> Result<u64, AppError> {
            Err(internal("the store did not answer"))
        }
    }

    /// A store of unique keys that does not answer, and how many keys each
    /// call asked it to keep or to free.
    #[derive(Default)]
    struct KeysDown {
        refreshes: Mutex<Vec<usize>>,
        releases: Mutex<Vec<usize>>,
    }

    #[async_trait]
    impl UniqueKeys for KeysDown {
        async fn take(
            &self,
            _: &str,
            _: UniqueKey,
            _: JobId,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<JobId, AppError> {
            Err(internal("the store did not answer"))
        }

        async fn refresh(
            &self,
            held: &[(&str, UniqueKey, JobId)],
            _: Timestamp,
        ) -> Result<(), AppError> {
            self.refreshes.lock().unwrap().push(held.len());
            Err(internal("the store did not answer"))
        }

        async fn release(&self, held: &[(&str, UniqueKey, JobId)]) -> Result<(), AppError> {
            self.releases.lock().unwrap().push(held.len());
            Err(internal("the store did not answer"))
        }

        async fn give_up(&self, _: &str, _: UniqueKey, _: JobId) -> Result<(), AppError> {
            unreachable!("a worker queues no job")
        }
    }

    /// `ClaimJobs` on `jobs`' queue at `now`, with a store of keys that does
    /// not answer.
    fn keys_down(jobs: &Jobs, now: Timestamp) -> (ClaimJobs, Arc<KeysDown>) {
        let keys = Arc::new(KeysDown::default());
        let claim = ClaimJobs::new(
            jobs.queue.clone(),
            jobs.dead.clone(),
            keys.clone(),
            Arc::new(JobCatalog::new([DELETE_CONTENT]).unwrap()),
            Arc::new(FixedClock(now)),
        );
        (claim, keys)
    }

    /// Queues a job of a kind that no worker here knows, due at `run_at`.
    async fn unknown(jobs: &Jobs, run_at: Timestamp) {
        let job = QueuedJob::new(
            JobId::generate(),
            "reports:Build",
            "{}",
            run_at,
            run_at,
            None,
        );
        jobs.queue.push(&job).await.unwrap();
    }

    /// However long the first claim took to set its jobs aside, the next
    /// one leases its jobs from the time it claims them, so that their
    /// leases have not run out before their tries start.
    #[tokio::test]
    async fn a_later_claim_leases_from_the_time_it_claims() {
        let jobs = Jobs::new();
        for seconds in [-5, -4, -3] {
            unknown(&jobs, at(seconds)).await;
        }
        let ours = enqueue(&jobs, at(-1)).await;
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace

        let claims = slow(&jobs, at(0), at(2)).execute(3).await.unwrap();

        assert_eq!(claims.len(), 1);
        assert_eq!(
            claims[0].job().id(),
            ours,
            "claimed after three passed over"
        );
        let again = jobs
            .at(at(2 + lease - 1))
            .claim_jobs
            .execute(10)
            .await
            .unwrap();
        assert!(
            again.iter().all(|claim| claim.job().id() != ours),
            "leased until {lease} seconds after it was claimed"
        );
    }

    /// Else ten claims that each take seconds, as when the queue or a store
    /// answers slowly, would make the worker look stuck.
    #[tokio::test]
    async fn a_round_that_has_taken_seconds_claims_no_more() {
        let jobs = Jobs::new();
        for seconds in [-3, -2] {
            unknown(&jobs, at(seconds)).await;
        }
        let ours = enqueue(&jobs, at(-1)).await;

        let round = slow(&jobs, at(0), at(3)).execute(2).await.unwrap();

        assert!(round.is_empty(), "both set aside: {round:?}");
        let next = jobs.at(at(3)).claim_jobs.execute(2).await.unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].job().id(), ours);
    }

    /// The claim that holds a job to run is the last: a later one, once
    /// setting jobs aside had outlasted that job's lease, would claim the
    /// job again, and kill it on its last try while the worker runs it.
    #[tokio::test]
    async fn a_claim_that_holds_a_job_to_run_is_the_last() {
        let jobs = Jobs::new();
        let ours = enqueue(&jobs, at(-400)).await;
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace
        // Its first try never ends: its lease runs out at -40.
        jobs.at(at(-400)).claim_jobs.execute(10).await.unwrap();
        unknown(&jobs, at(-50)).await;

        // Passing over the other job outlasts the lease of the last try.
        let claims = slow(&jobs, at(0), at(lease + 1)).execute(2).await.unwrap();

        let claimed: Vec<_> = claims.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(claimed, [ours]);
        assert_eq!(claims[0].job().attempt(), 2, "DELETE_CONTENT's last try");
        let dead = jobs.dead_jobs().await;
        assert!(dead.is_empty(), "killed while it runs: {dead:?}");
    }

    /// Error trackers tell failures apart by the error, and a JSON log
    /// keeps only its message: the rest is in `details`.
    #[tokio::test]
    async fn a_dead_job_that_cannot_be_kept_is_logged_with_its_cause_as_the_error() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace
        // Both of DELETE_CONTENT's tries never end.
        jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(lease)).claim_jobs.execute(10).await.unwrap();
        let claim = ClaimJobs::new(
            jobs.queue.clone(),
            Arc::new(Down),
            jobs.keys.clone(),
            Arc::new(JobCatalog::new([DELETE_CONTENT, SEND_RECEIPT]).unwrap()),
            Arc::new(FixedClock(at(2 * lease + 1))),
        );
        let traced = TracedErrors::start();

        let claims = claim.execute(10).await.unwrap();

        assert!(claims.is_empty(), "out of tries: {claims:?}");
        let events = traced.events();
        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert_eq!(
            event.message,
            "could not keep a dead job; it will be claimed again"
        );
        assert_eq!(event.errors["error"], ["the store did not answer"]);
        let details = &event.fields["details"];
        assert!(
            details.contains("Internal") && details.contains("the store did not answer"),
            "{details}"
        );
    }

    #[tokio::test]
    async fn a_claim_keeps_the_key_of_each_job_it_takes() {
        let jobs = Jobs::new();
        let keys = ["files/1", "files/2"];
        let dispatch = async |now, key: &str| {
            let job = NewJob::new(DELETE_CONTENT, &key).unwrap().unique_by(key);
            let queued = jobs.at(now).enqueue_job.execute(job, None).await;
            queued.unwrap()
        };
        let first = [
            dispatch(at(0), keys[0]).await,
            dispatch(at(0), keys[1]).await,
        ];

        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        assert_eq!(claims.len(), 2);
        let later = at(0) + KEY_HOLD;
        let again = [
            dispatch(later, keys[0]).await,
            dispatch(later, keys[1]).await,
        ];
        assert_eq!(again, first, "held for longer than before the claim");
    }

    /// Each call to keep keys may wait seconds for an answer, while the
    /// leases run: a claim makes one for all its jobs. A store that fails
    /// goes on trying to keep what it was asked to, so each claim of a round
    /// asks, whatever became of the one before. The jobs run all the same.
    #[tokio::test]
    async fn each_claim_of_a_round_asks_once_for_the_keys_of_its_jobs() {
        let jobs = Jobs::new();
        for key in ["files/1", "files/2"] {
            // Due the longest, and set aside: the first claim's.
            let id = JobId::generate();
            let unknown = QueuedJob::new(id, "files:Unknown", "{}", at(0), at(0), None)
                .with_unique_key(Some(UniqueKey::of(key)));
            jobs.queue.push(&unknown).await.unwrap();
            let job = NewJob::new(DELETE_CONTENT, &key).unwrap().unique_by(key);
            jobs.at(at(1)).enqueue_job.execute(job, None).await.unwrap();
        }
        let (claim, keys) = keys_down(&jobs, at(1));

        let claims = claim.execute(2).await.unwrap();

        assert_eq!(claims.len(), 2, "claimed to run, by the second claim");
        assert_eq!(*keys.refreshes.lock().unwrap(), [2, 2]);
    }

    /// As for keeping keys: each call may wait seconds for an answer, while
    /// the leases of the claim's other jobs run.
    #[tokio::test]
    async fn a_claim_releases_the_keys_of_all_that_died_in_it_together() {
        let jobs = Jobs::new();
        for key in ["files/1", "files/2"] {
            let job = NewJob::new(DELETE_CONTENT, &key).unwrap().unique_by(key);
            jobs.at(at(0)).enqueue_job.execute(job, None).await.unwrap();
        }
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace
        // Both of DELETE_CONTENT's tries never end.
        jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(lease)).claim_jobs.execute(10).await.unwrap();
        let (claim, keys) = keys_down(&jobs, at(2 * lease));

        let claims = claim.execute(10).await.unwrap();

        assert!(claims.is_empty(), "out of tries: {claims:?}");
        assert_eq!(jobs.dead_jobs().await.len(), 2);
        assert_eq!(*keys.releases.lock().unwrap(), [2]);
    }

    /// As when its last try ends: see `FinishJob`.
    #[tokio::test(start_paused = true)]
    async fn a_job_of_a_schedule_out_of_tries_frees_its_key_though_the_queues_answer_is_lost() {
        let jobs = Jobs::new();
        let job = || {
            NewJob::new(SEND_SUMMARY, &())
                .unwrap()
                .unique_by("schedule")
        };
        jobs.at(at(0))
            .enqueue_job
            .execute(job(), None)
            .await
            .unwrap();
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace
        // Neither of SEND_SUMMARY's tries ends.
        for seconds in [0, lease] {
            let claims = jobs.at(at(seconds)).claim_jobs.execute(10).await.unwrap();
            assert_eq!(claims.len(), 1);
        }
        let now = jobs.at(at(2 * lease));
        let claim = ClaimJobs::new(
            Arc::new(LosesAnswers(jobs.queue.clone())),
            jobs.dead.clone(),
            jobs.keys.clone(),
            now.catalog.clone(),
            now.clock.clone(),
        );

        assert!(claim.execute(10).await.unwrap().is_empty());

        assert_eq!(jobs.dead_jobs().await.len(), 1);
        let next = now.enqueue_job.execute_and_tell(job(), None).await.unwrap();
        assert!(matches!(next, Enqueued::New(_)), "{next:?}");
    }

    #[tokio::test]
    async fn a_mixed_round_returns_runnable_work_before_scanning_again() {
        let jobs = Jobs::new();
        let first = enqueue(&jobs, at(-3)).await;
        unknown(&jobs, at(-2)).await;
        let next = enqueue(&jobs, at(-1)).await;

        let claims = slow(&jobs, at(0), at(1)).execute(2).await.unwrap();

        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].job().id(), first);
        assert_eq!(claims[0].job().attempt(), 1);
        let claims = jobs.at(at(0)).claim_jobs.execute(2).await.unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].job().id(), next);
    }

    #[tokio::test]
    async fn leases_jobs_for_the_longest_timeout_and_a_minute() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace

        assert_eq!(
            jobs.at(at(0)).claim_jobs.execute(10).await.unwrap().len(),
            1
        );

        assert!(
            jobs.at(at(lease - 1))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
        let again = jobs.at(at(lease)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(again[0].job().attempt(), 2, "its worker stopped");
    }

    #[tokio::test]
    async fn a_job_whose_last_try_never_ended_dies_when_it_is_claimed_again() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("the store did not answer")))
            .await
            .unwrap();
        // DELETE_CONTENT allows 2 tries: the second starts, and never ends.
        let second = jobs.at(at(3_600)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(second[0].job().attempt(), 2);

        let third = jobs.at(at(7_200)).claim_jobs.execute(10).await.unwrap();

        assert!(third.is_empty(), "not run a third time");
        let dead = jobs.dead_jobs().await;
        assert_eq!(dead.len(), 1);
        assert_eq!((dead[0].attempts, dead[0].died_at), (2, at(7_200)));
        assert!(
            dead[0].error.starts_with("out of tries"),
            "{}",
            dead[0].error
        );
        assert!(
            dead[0]
                .error
                .ends_with("internal: the store did not answer")
        );
    }

    /// During a rollout, an older release's worker meets a job that a newer
    /// release queued, of a kind the older one does not know.
    #[tokio::test]
    async fn a_worker_without_a_kinds_handler_leaves_its_jobs_for_one_with_it() {
        const REPORT: JobKind = JobKind::new("reports:Build");
        let jobs = Jobs::new();
        let newer = QueuedJob::new(JobId::generate(), REPORT.name(), "{}", at(0), at(0), None);
        jobs.queue.push(&newer).await.unwrap();

        let older = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        assert!(older.is_empty());
        assert!(jobs.dead_jobs().await.is_empty(), "left, not killed");
        assert!(
            jobs.knowing(at(14), REPORT)
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty(),
            "due again 15 seconds later"
        );
        let claims = jobs
            .knowing(at(15), REPORT)
            .claim_jobs
            .execute(10)
            .await
            .unwrap();
        assert_eq!(claims[0].job().id(), newer.id().as_uuid());
        assert_eq!(claims[0].job().attempt(), 1, "passing it over was no try");
    }

    /// After a rollback, no running release knows the kind: the job ends
    /// where admins see it, a day after a worker first passed it over.
    #[tokio::test]
    async fn a_job_of_a_kind_no_worker_knows_dies_after_a_day() {
        let jobs = Jobs::new();
        let gone = QueuedJob::new(JobId::generate(), "files:Gone", "{}", at(0), at(0), None);
        jobs.queue.push(&gone).await.unwrap();
        let (mut now, mut claims) = (0, 0);
        // Passed over at 0, then due again after as long as it has waited
        // since, from 15 seconds to 5 minutes.
        while jobs.dead_jobs().await.is_empty() {
            let claimed = jobs.at(at(now)).claim_jobs.execute(10).await.unwrap();
            assert!(claimed.is_empty());
            claims += 1;
            assert!(claims < 300, "one claim every 5 minutes at most");
            now += pass_over_delay(TimeDelta::seconds(now)).num_seconds();
        }

        let dead = jobs.dead_jobs().await;
        assert_eq!(dead[0].id, gone.id().as_uuid());
        assert_eq!(dead[0].attempts, 0, "never tried");
        assert!(
            (86_400..=86_400 + 300).contains(&(dead[0].died_at.timestamp() - 1_800_000_000)),
            "{}",
            dead[0].died_at
        );
        assert_eq!(
            dead[0].error,
            "for 24 hours, workers that do not know the job kind files:Gone passed it over: \
             retry it once one that knows the kind runs"
        );
    }

    /// Only a try that ends gives the job back, and forgets when it was
    /// passed over. One that never ends, as when its worker stops, leaves
    /// the day counted from the first pass-over, and the dead job's tries
    /// show it.
    #[tokio::test]
    async fn a_try_that_never_ends_leaves_the_day_counted_from_the_first_pass_over() {
        const REPORT: JobKind = JobKind::new("reports:Build");
        let jobs = Jobs::new();
        let newer = QueuedJob::new(JobId::generate(), REPORT.name(), "{}", at(0), at(0), None);
        jobs.queue.push(&newer).await.unwrap();
        assert!(
            jobs.at(at(0))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
        let knowing = jobs
            .knowing(at(15), REPORT)
            .claim_jobs
            .execute(10)
            .await
            .unwrap();
        assert_eq!(knowing.len(), 1, "a try that never ends");
        let lease = 300 + 60; // SEND_RECEIPT's timeout, then the grace

        let older = jobs
            .at(at(15 + lease))
            .claim_jobs
            .execute(10)
            .await
            .unwrap();
        assert!(older.is_empty());
        assert!(jobs.dead_jobs().await.is_empty(), "passed over again");
        let day = UNKNOWN_KIND_PATIENCE.num_seconds();
        jobs.at(at(day)).claim_jobs.execute(10).await.unwrap();

        let dead = jobs.dead_jobs().await;
        assert_eq!(dead.len(), 1, "a day after the first pass-over");
        assert_eq!((dead[0].attempts, dead[0].died_at), (1, at(day)));
        assert!(
            dead[0].error.starts_with(
                "for 24 hours, workers that do not know the job kind reports:Build passed it over"
            ),
            "{}",
            dead[0].error
        );
    }

    #[tokio::test]
    async fn jobs_it_passes_over_do_not_crowd_out_those_it_can_run() {
        let jobs = Jobs::new();
        for seconds in [-5, -4, -3] {
            let other = QueuedJob::new(
                JobId::generate(),
                "reports:Build",
                "{}",
                at(seconds),
                at(seconds),
                None,
            );
            jobs.queue.push(&other).await.unwrap();
        }
        let ours = [enqueue(&jobs, at(-2)).await, enqueue(&jobs, at(-1)).await];

        let worker = jobs.at(at(0));
        let claims = worker.claim_jobs.execute(2).await.unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].job().id(), ours[0], "behind three it passed over");
        let next = worker.claim_jobs.execute(2).await.unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].job().id(), ours[1]);
    }
}
