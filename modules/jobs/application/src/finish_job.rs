use std::{error::Error as _, sync::Arc};

use jobs_domain::{
    ClaimedJob, DeadJob, DeadJobRepository, JobCatalog, JobQueue, QueuedJob, UNKNOWN_KIND_PATIENCE,
    UniqueKeys, clip_error, pass_over_delay, put_off_delay, retry_delay,
};
use kernel::{AppError, Clock, ErrorKind, PageRequest, Timestamp};

use crate::{
    Claim,
    enqueue_job::{refresh, release},
    take_turn::RunPayload,
};

/// The code of the error that puts a job off for want of a turn, where the
/// job's module is off in this process. The queue then goes on knowing since
/// when workers have left the job for another process
/// ([`FinishJob::leave`]), which a job put off otherwise forgets: else one
/// that finds no turn now and then would be left for ever.
pub const NO_TURN_WHILE_OFF: &str = "job.no_turn_while_off";

/// Ends a try with what its handler returned.
#[derive(Clone)]
pub struct FinishJob {
    queue: Arc<dyn JobQueue>,
    dead: Arc<dyn DeadJobRepository>,
    keys: Arc<dyn UniqueKeys>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

/// What became of a job after a try.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The try succeeded: the job is done.
    Done,
    /// The try failed, and the job will be tried again from `at`.
    Retried { at: Timestamp },
    /// The job could not run yet, and will be tried from `at`: this one did
    /// not count as a try.
    PutOff { at: Timestamp },
    /// The job is kept as a dead job: the try failed for good, or it was
    /// the last one the job's kind allows, or for a day no worker that can
    /// run the job took it.
    Dead,
}

impl Outcome {
    /// `done`, `retried`, `put_off` or `dead`: for logs and metrics.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Retried { .. } => "retried",
            Self::PutOff { .. } => "put_off",
            Self::Dead => "dead",
        }
    }
}

impl FinishJob {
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

    /// Ends `claim`'s try with what its handler returned:
    /// - success completes the job;
    /// - an error that says when to try again
    ///   ([`AppError::retry_after`]) puts it off until then
    ///   ([`put_off_delay`]), and the try does not count;
    /// - an `Internal` error gives it back, to be tried again after
    ///   [`retry_delay`], while its kind allows more tries;
    /// - any other error, or one on the last try, keeps it as a dead job.
    ///
    /// A job unique by a key releases it once it is done or dead, and keeps
    /// it while it waits to be tried again. If the claim's lease has run out
    /// and another worker has claimed the job since, this changes nothing,
    /// the key included.
    pub async fn execute(
        &self,
        claim: &Claim,
        outcome: Result<(), AppError>,
    ) -> Result<Outcome, AppError> {
        let err = match outcome {
            Ok(()) => {
                let left = self.queue.complete(&claim.job).await;
                let job = claim.job.job();
                if leaves_its_key(&self.catalog, job, &left) {
                    release(&*self.keys, [job]).await;
                }
                left?;
                return Ok(Outcome::Done);
            }
            Err(err) => err,
        };
        let now = self.clock.now();
        let job = claim.job.job();
        let error = describe(&err);
        if let Some(wait) = err.retry_after() {
            let at = now + put_off_delay(wait);
            let since = job
                .passed_over_at()
                .filter(|_| err.code() == NO_TURN_WHILE_OFF);
            self.queue.pass_over(&claim.job, at, since).await?;
            refresh(&*self.keys, [job], at).await;
            tracing::debug!(
                reason = %error,
                retry_at = %at,
                "the job cannot run yet; it is put off"
            );
            return Ok(Outcome::PutOff { at });
        }
        if err.kind() == ErrorKind::Internal && job.attempts() < claim.kind.max_attempts() {
            let at = now + retry_delay(job.id(), job.attempts());
            self.queue
                .retry(&claim.job, at, &clip_error(&error))
                .await?;
            refresh(&*self.keys, [job], at).await;
            tracing::warn!(error = %error, retry_at = %at, "the job failed; it will be tried again");
            return Ok(Outcome::Retried { at });
        }
        self.kill(claim, job.attempts(), &err, &error, now).await
    }

    /// Leaves `claim`'s job, which this process cannot run because of `why`,
    /// for a worker of one that can, untried, as
    /// [`ClaimJobs`](crate::ClaimJobs) leaves one whose kind it does not
    /// know. Once workers have left it for [`UNKNOWN_KIND_PATIENCE`], keeps
    /// it as a dead job instead.
    pub async fn leave(&self, claim: &Claim, why: &AppError) -> Result<Outcome, AppError> {
        let now = self.clock.now();
        let job = claim.job.job();
        let reason = describe(why);
        let first = job.passed_over_at();
        let since = first.unwrap_or(now);
        if now - since >= UNKNOWN_KIND_PATIENCE {
            let error = format!(
                "for {} hours, workers that cannot run the job left it for one that can: retry it \
                 once one runs. The last one said {reason}",
                UNKNOWN_KIND_PATIENCE.num_hours()
            );
            // This claim ran nothing: the job was tried one time fewer.
            let tries = job.attempts().saturating_sub(1);
            return self.kill(claim, tries, why, &error, now).await;
        }
        // Its unique key, if it has one, outlasts the wait: the claim keeps
        // it for longer.
        let at = now + pass_over_delay(now - since);
        self.queue.pass_over(&claim.job, at, Some(since)).await?;
        if first.is_none() {
            tracing::info!(
                reason = %reason,
                due_at = %at,
                "this worker cannot run the job, and leaves it for one that can. It dies if none \
                 takes it within a day"
            );
        } else {
            tracing::debug!(
                reason = %reason,
                due_at = %at,
                "left the job for a worker that can run it, again"
            );
        }
        Ok(Outcome::PutOff { at })
    }

    /// Keeps `claim`'s job as a dead job after `tries` tries, because of
    /// `err`. Admins read `details`.
    async fn kill(
        &self,
        claim: &Claim,
        tries: u32,
        err: &AppError,
        details: &str,
        now: Timestamp,
    ) -> Result<Outcome, AppError> {
        let death = Death {
            job: &claim.job,
            tries,
            error: details,
            now,
        };
        let buried = bury(&*self.queue, &*self.dead, &self.catalog, death).await;
        if buried.leaves_its_key {
            release(&*self.keys, [claim.job.job()]).await;
        }
        buried.died?;
        tracing::error!(
            error = err.source().unwrap_or(err),
            details = %details,
            "the job died; an admin can retry it"
        );
        Ok(Outcome::Dead)
    }
}

/// Whether the unique key of `job` is to be released, now that the queue was
/// asked to take it out, and answered `left`: it is if the job has left the
/// queue. If another claim holds the job, its lease having run out, that
/// claim's try ends it, and releases its key.
///
/// Where the queue does not say, only its answer may be lost, and then nobody
/// else would release the key before it expires. A run of a schedule leaves it,
/// so that no time is left out while nothing runs: should it come back, no
/// other runs beside it ([`TakeTurn`](crate::TakeTurn)). Any other job keeps
/// it, also one of the same kind, since only the key keeps a second one out.
fn leaves_its_key(catalog: &JobCatalog, job: &QueuedJob, left: &Result<bool, AppError>) -> bool {
    match left {
        Ok(left) => *left,
        Err(_) => RunPayload::of(catalog, job.kind(), job.payload(), job.tenant()).is_some(),
    }
}

/// A job that dies at `now`, after `tries` tries, because of `error`.
pub(crate) struct Death<'a> {
    pub job: &'a ClaimedJob,
    pub tries: u32,
    pub error: &'a str,
    pub now: Timestamp,
}

/// What became of a job that was to be [buried](bury).
pub(crate) struct Buried {
    /// Whether it died, and is kept as a dead job. If its lease has run out
    /// and another claim holds it, it did not: that claim's try decides what
    /// becomes of it.
    pub died: Result<bool, AppError>,
    /// Whether the caller is to release its unique key.
    pub leaves_its_key: bool,
}

/// Keeps the job of `death` as a dead job, then takes it out of the queue. If
/// another claim holds it, the dead job is forgotten again.
///
/// Of the dead jobs that a schedule queued itself, this keeps the one for the
/// newest time, as `catalog` says.
pub(crate) async fn bury(
    queue: &dyn JobQueue,
    dead: &dyn DeadJobRepository,
    catalog: &JobCatalog,
    death: Death<'_>,
) -> Buried {
    let job = death.job.job();
    let record = DeadJob::new(job, death.tries, death.error, death.now);
    // Kept before it leaves the queue: if taking it out fails, it is
    // claimed and dies again, but it is never lost.
    if let Err(err) = dead.insert(&record).await {
        return Buried {
            died: Err(err),
            leaves_its_key: false,
        };
    }
    let left = queue.complete(death.job).await;
    let leaves_its_key = leaves_its_key(catalog, job, &left);
    let died = match left {
        // Only this death: if the other claim's try killed the job too, it
        // kept a dead job of its own in place of this one, which stays.
        Ok(false) => dead.forget(&record).await.map(|_| {
            tracing::warn!("the job's lease ran out before it died; another worker holds it");
            false
        }),
        left => left,
    };
    if matches!(died, Ok(true))
        && catalog.keeps_newest_dead(job.kind())
        && let Err(err) = forget_older(dead, catalog, &record).await
    {
        tracing::warn!(
            error = ?err,
            job.kind = job.kind(),
            "could not forget the dead jobs of a schedule from before this one; the next one \
             that dies takes them with it"
        );
    }
    Buried {
        died,
        leaves_its_key,
    }
}

/// Forgets the dead jobs of `newest`'s schedule for times before its own, if
/// the schedule queued all of them itself. It looks among the last hundred of
/// the kind that died, and leaves what somebody else queued, whether as a run
/// or for other work, as every dead job.
async fn forget_older(
    dead: &dyn DeadJobRepository,
    catalog: &JobCatalog,
    newest: &DeadJob,
) -> Result<(), AppError> {
    let place = |job: &DeadJob| {
        let run = RunPayload::of(catalog, job.kind(), job.payload(), job.tenant())?;
        run.by_schedule.then(|| (run.time, job.id()))
    };
    let Some(newest_place) = place(newest) else {
        return Ok(());
    };
    let last = PageRequest::first(PageRequest::MAX_LIMIT)?;
    for job in dead.list(Some(newest.kind()), last).await?.items() {
        if place(job).is_some_and(|place| place < newest_place) {
            dead.forget(job).await?;
        }
    }
    Ok(())
}

/// Why a try failed, for admins and the logs: the error's code and
/// message, then each of its causes.
fn describe(err: &AppError) -> String {
    let mut text = err.code().to_owned();
    if err.kind() != ErrorKind::Internal {
        // An internal error's message is only "internal error".
        text.push_str(": ");
        text.push_str(err.message());
    }
    let mut cause = err.source();
    while let Some(source) = cause {
        text.push_str(": ");
        text.push_str(&source.to_string());
        cause = source.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, time::Duration};

    use kernel::{
        Actor, JobKind, NewJob, ScheduledRun, TenantId, TimeDelta,
        testing::{ErrorEvent, TracedErrors},
    };

    use super::*;
    use crate::{
        Enqueued,
        testing::{
            DELETE_CONTENT, DeadJobsDown, Jobs, LosesAnswers, SEND_SUMMARY, at, enqueue, internal,
            kill, kill_this,
        },
    };

    #[tokio::test]
    async fn a_job_that_succeeds_is_done() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(1))
            .finish_job
            .execute(&claims[0], Ok(()))
            .await
            .unwrap();

        assert_eq!(outcome, Outcome::Done);
        let later = jobs.at(at(86_400)).claim_jobs.execute(10).await.unwrap();
        assert!(later.is_empty() && jobs.dead_jobs().await.is_empty());
    }

    #[tokio::test]
    async fn an_internal_error_is_tried_again_after_a_wait() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("the store did not answer")))
            .await
            .unwrap();

        let Outcome::Retried { at: again } = outcome else {
            panic!("{outcome:?}")
        };
        let wait = again - at(1);
        assert!(
            (TimeDelta::milliseconds(7_500)..=TimeDelta::seconds(15)).contains(&wait),
            "{wait}"
        );
        let not_yet = again - TimeDelta::milliseconds(1);
        assert!(
            jobs.at(not_yet)
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
        let second = jobs.at(again).claim_jobs.execute(10).await.unwrap();
        assert_eq!(second[0].job().attempt(), 2);
    }

    #[tokio::test]
    async fn a_job_on_its_last_try_dies_of_any_error() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("down")))
            .await
            .unwrap();
        let second = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(61))
            .finish_job
            .execute(&second[0], Err(internal("still down")))
            .await
            .unwrap();

        assert_eq!(outcome, Outcome::Dead, "DELETE_CONTENT allows 2 tries");
        let dead = jobs.dead_jobs().await;
        assert_eq!(
            (dead[0].attempts, dead[0].error.as_str(), dead[0].died_at),
            (2, "internal: still down", at(61))
        );
        assert!(
            jobs.at(at(86_400))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// The job that the schedule of [`SEND_SUMMARY`] queues for `time`.
    fn own(time: Timestamp) -> NewJob {
        RunPayload::job(SEND_SUMMARY, time).unwrap()
    }

    /// One that somebody asked for, of the same kind.
    fn asked_for(time: Timestamp) -> NewJob {
        ScheduledRun { time }.job(SEND_SUMMARY).unwrap()
    }

    /// One of the same kind that is for other work, and unique by its own key.
    fn other_work() -> NewJob {
        let job = NewJob::new(SEND_SUMMARY, &"north").unwrap();
        job.unique_by("north")
    }

    /// What the schedule itself would queue, but for a tenant, whose own it is
    /// then.
    fn of_a_tenant(time: Timestamp) -> NewJob {
        own(time).in_tenant(TenantId::generate())
    }

    async fn ids_of_the_dead(jobs: &Jobs) -> Vec<uuid::Uuid> {
        let dead = jobs.dead_jobs().await;
        dead.iter().map(|dead| dead.id).collect()
    }

    /// One that fails each time leaves one, not one after another.
    #[tokio::test]
    async fn of_the_dead_jobs_that_a_schedule_queued_itself_the_newest_is_kept() {
        let jobs = Jobs::new();
        kill_this(&jobs, at(0), own(at(0))).await;
        kill_this(&jobs, at(900), own(at(900))).await;
        let others = [
            kill_this(&jobs, at(901), asked_for(at(0))).await,
            kill_this(&jobs, at(902), other_work()).await,
            kill_this(&jobs, at(903), of_a_tenant(at(0))).await,
            kill(&jobs, at(904)).await,
        ];
        let newest = kill_this(&jobs, at(1_800), own(at(1_800))).await;

        let mut kept = ids_of_the_dead(&jobs).await;
        assert_eq!(kept.remove(0), newest);
        kept.reverse();
        assert_eq!(kept, others);
    }

    /// Of a day that an admin does again while the next one fails, both stay:
    /// neither stands for the other. The next that dies takes both.
    #[tokio::test]
    async fn a_dead_job_that_an_admin_retried_in_vain_takes_no_newer_one_with_it() {
        let jobs = Jobs::new();
        let first = kill_this(&jobs, at(0), own(at(0))).await;
        let retry = jobs.at(at(890)).retry_dead_job;
        retry.execute(&Actor::system(), first).await.unwrap();
        let again = jobs.at(at(890)).claim_jobs.execute(10).await.unwrap();
        let second = kill_this(&jobs, at(900), own(at(900))).await;
        let finish = jobs.at(at(901)).finish_job;
        let gone = AppError::not_found("orders.not_found", "no such order");
        let died = finish.execute(&again[0], Err(gone)).await;
        assert_eq!(died.unwrap(), Outcome::Dead);

        assert_eq!(ids_of_the_dead(&jobs).await, [first, second]);

        let third = kill_this(&jobs, at(1_800), own(at(1_800))).await;
        assert_eq!(ids_of_the_dead(&jobs).await, [third]);
    }

    /// The queue has forgotten the job, and only its answer was lost: nobody
    /// else would release the key, and the schedule's times would be left out
    /// until it expires.
    #[tokio::test(start_paused = true)]
    async fn a_run_of_a_schedule_frees_its_key_though_the_queues_answer_is_lost() {
        let gone = || AppError::not_found("orders.not_found", "no such order");
        let of_another_kind = NewJob::new(DELETE_CONTENT, &()).unwrap();
        for (job, frees_it) in [
            (own(at(0)), true),
            (asked_for(at(0)), true),
            (other_work(), false),
            (of_a_tenant(at(0)), false),
            (of_another_kind.unique_by("files/1"), false),
        ] {
            for outcome in [Ok(()), Err(gone())] {
                let jobs = Jobs::new();
                let now = jobs.at(at(0));
                now.enqueue_job.execute(job.clone(), None).await.unwrap();
                let claims = now.claim_jobs.execute(10).await.unwrap();
                let finish = FinishJob::new(
                    Arc::new(LosesAnswers(jobs.queue.clone())),
                    jobs.dead.clone(),
                    jobs.keys.clone(),
                    now.catalog.clone(),
                    now.clock.clone(),
                );

                let ended = finish.execute(&claims[0], outcome).await;

                assert_eq!(ended.unwrap_err().kind(), ErrorKind::Internal);
                let next = now.enqueue_job.execute_and_tell(job.clone(), None);
                let queued = matches!(next.await.unwrap(), Enqueued::New(_));
                assert_eq!(queued, frees_it, "{job:?}");
            }
        }
    }

    /// The queue still has the job, here or with another claim, so it runs
    /// again: freed, its key would let a second one in beside it.
    #[tokio::test]
    async fn a_job_that_dies_while_the_store_of_dead_jobs_is_away_keeps_its_key() {
        for job in [own(at(0)), other_work()] {
            for claimed_again in [false, true] {
                let jobs = Jobs::new();
                let dispatch = async |now| {
                    let enqueue = jobs.at(now).enqueue_job;
                    enqueue.execute_and_tell(job.clone(), None).await.unwrap()
                };
                let first = dispatch(at(0)).await.id();
                let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
                let mut now = at(1);
                if claimed_again {
                    // Its lease ran out. The store takes the dead job, and
                    // does not answer when it is to forget it.
                    now = at(600);
                    let again = jobs.at(now).claim_jobs.execute(10).await.unwrap();
                    assert_eq!(again.len(), 1);
                }
                let use_cases = jobs.at(now);
                let finish = FinishJob::new(
                    jobs.queue.clone(),
                    Arc::new(DeadJobsDown {
                        keeps: claimed_again.then(|| jobs.dead.clone()),
                    }),
                    jobs.keys.clone(),
                    use_cases.catalog.clone(),
                    use_cases.clock.clone(),
                );

                let gone = AppError::not_found("orders.not_found", "no such order");
                let ended = finish.execute(&claims[0], Err(gone)).await;

                assert_eq!(ended.unwrap_err().kind(), ErrorKind::Internal);
                let held = Enqueued::Held(first);
                assert_eq!(dispatch(now).await, held, "{job:?}, {claimed_again}");
            }
        }
    }

    /// What killed the job is the event's error, so that an error tracker
    /// files dead jobs by it: an internal error's cause, or the error
    /// itself. `details` holds the text that admins read.
    #[tokio::test]
    async fn a_dead_job_is_logged_with_what_killed_it_as_the_error() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("down")))
            .await
            .unwrap();
        let second = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();
        enqueue(&jobs, at(60)).await;
        let other = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();
        let traced = TracedErrors::start();

        jobs.at(at(61))
            .finish_job
            .execute(&second[0], Err(internal("still down")))
            .await
            .unwrap();
        let gone = AppError::not_found("files.not_found", "no file has that id");
        jobs.at(at(61))
            .finish_job
            .execute(&other[0], Err(gone))
            .await
            .unwrap();

        let died = |error: &str, details: &str| ErrorEvent {
            message: "the job died; an admin can retry it".to_owned(),
            errors: BTreeMap::from([("error".to_owned(), vec![error.to_owned()])]),
            fields: BTreeMap::from([("details".to_owned(), details.to_owned())]),
        };
        assert_eq!(
            traced.events(),
            [
                died("still down", "internal: still down"),
                died(
                    "no file has that id",
                    "files.not_found: no file has that id"
                ),
            ]
        );
    }

    #[tokio::test]
    async fn any_other_error_kills_the_job_at_once() {
        let jobs = Jobs::new();
        let id = enqueue(&jobs, at(0)).await;
        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();

        let outcome = jobs
            .at(at(1))
            .finish_job
            .execute(
                &claims[0],
                Err(AppError::not_found(
                    "files.not_found",
                    "no file has that id",
                )),
            )
            .await
            .unwrap();

        assert_eq!(outcome, Outcome::Dead);
        let dead = jobs.dead_jobs().await;
        assert_eq!(dead[0].id, id);
        assert_eq!(dead[0].attempts, 1);
        assert_eq!(dead[0].error, "files.not_found: no file has that id");
        assert_eq!(dead[0].payload, r#""files/1""#);
    }

    fn come_back_in(seconds: u64) -> AppError {
        AppError::too_many_requests(
            "mail.busy",
            "the provider asks to wait",
            Duration::from_secs(seconds),
        )
    }

    #[tokio::test]
    async fn a_job_put_off_runs_when_its_handler_asked_and_counts_no_try() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        // Far more often than its kind, DELETE_CONTENT, allows tries: 2.
        for round in 0..5 {
            let due = at(round * 60);
            let claims = jobs.at(due).claim_jobs.execute(10).await.unwrap();
            assert_eq!(claims.len(), 1, "round {round}");
            assert_eq!(claims[0].job().attempt(), 1, "none before it counted");

            let outcome = jobs
                .at(due)
                .finish_job
                .execute(&claims[0], Err(come_back_in(60)))
                .await
                .unwrap();

            let again = at((round + 1) * 60);
            assert_eq!(outcome, Outcome::PutOff { at: again });
            let not_yet = again - TimeDelta::milliseconds(1);
            let early = jobs.at(not_yet).claim_jobs.execute(10).await.unwrap();
            assert!(early.is_empty(), "not before it asked");
        }
        assert!(jobs.dead_jobs().await.is_empty());
    }

    /// A day is past the end of the claim's lease, and the hour more that a
    /// claim keeps the key for.
    #[tokio::test]
    async fn a_unique_job_put_off_for_a_day_holds_its_key_until_then() {
        let jobs = Jobs::new();
        let dispatch = async |seconds: i64| {
            let job = NewJob::new(DELETE_CONTENT, &"files/1").unwrap();
            jobs.at(at(seconds))
                .enqueue_job
                .execute(job.unique_by("files/1"), None)
                .await
                .unwrap()
        };
        let first = dispatch(0).await;
        let claims = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(0))
            .finish_job
            .execute(&claims[0], Err(come_back_in(24 * 60 * 60)))
            .await
            .unwrap();

        let second = dispatch(24 * 60 * 60 - 1).await;

        assert_eq!(second, first, "nothing else was queued");
    }

    /// As after a rollback. The day that workers which do not know its kind
    /// leave it for one that does starts when one of them first meets it,
    /// however long it has been due by then.
    #[tokio::test]
    async fn a_job_put_off_gets_a_day_from_when_a_worker_that_does_not_know_it_comes() {
        const REPORT: JobKind = JobKind::new("reports:Build");
        const DAY: i64 = 24 * 60 * 60;
        let jobs = Jobs::new();
        let job = NewJob::new(REPORT, &()).unwrap();
        let newer = jobs.knowing(at(0), REPORT);
        newer.enqueue_job.execute(job, None).await.unwrap();
        let left_by_an_older_worker = async |seconds: i64| {
            let older = jobs.at(at(seconds)).claim_jobs.execute(10).await.unwrap();
            assert!(older.is_empty());
            assert!(jobs.dead_jobs().await.is_empty(), "left, not killed");
        };
        left_by_an_older_worker(0).await;
        let newer = jobs.knowing(at(15), REPORT);
        let claims = newer.claim_jobs.execute(10).await.unwrap();
        newer
            .finish_job
            .execute(&claims[0], Err(come_back_in(60)))
            .await
            .unwrap();

        // No worker ran for two days.
        let met = 2 * DAY;
        left_by_an_older_worker(met).await;
        left_by_an_older_worker(met + DAY - 1).await;

        let newer = jobs.knowing(at(met + DAY + 299), REPORT);
        let claims = newer.claim_jobs.execute(10).await.unwrap();
        assert_eq!(claims.len(), 1);
        assert_eq!(claims[0].job().attempt(), 1, "still untried");
    }

    /// Leaves the one job that is due after `seconds`, as a worker does whose
    /// process has the job's module off.
    async fn leave(jobs: &Jobs, seconds: i64) -> Outcome {
        let off = AppError::conflict("feature.module_off", "the module is off here");
        let jobs = jobs.at(at(seconds));
        let claims = jobs.claim_jobs.execute(10).await.unwrap();
        assert_eq!(claims.len(), 1);
        jobs.finish_job.leave(&claims[0], &off).await.unwrap()
    }

    #[tokio::test]
    async fn a_job_left_for_another_worker_is_due_again_soon_and_counts_no_try() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;

        assert_eq!(leave(&jobs, 0).await, Outcome::PutOff { at: at(15) });

        let early = jobs.at(at(14)).claim_jobs.execute(10).await.unwrap();
        assert!(early.is_empty());
        let other = jobs.at(at(15)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(other[0].job().attempt(), 1, "still untried");
    }

    /// The day starts when a worker first leaves it, however long ago the job
    /// was queued: this one waited three days for its time.
    #[tokio::test]
    async fn a_job_that_every_worker_leaves_for_a_day_dies_untried() {
        const DAY: i64 = 24 * 60 * 60;
        let due = 3 * DAY;
        let jobs = Jobs::new();
        let job = NewJob::new(DELETE_CONTENT, &"files/1").unwrap().at(at(due));
        jobs.at(at(0)).enqueue_job.execute(job, None).await.unwrap();

        assert_eq!(
            leave(&jobs, due).await,
            Outcome::PutOff { at: at(due + 15) }
        );
        let last = due + DAY + 299;
        let left = leave(&jobs, due + DAY - 1).await;
        assert_eq!(left, Outcome::PutOff { at: at(last) });
        assert_eq!(leave(&jobs, last).await, Outcome::Dead);

        let dead = jobs.dead_jobs().await;
        assert_eq!((dead[0].attempts, dead[0].died_at), (0, at(last)));
        assert_eq!(
            dead[0].error,
            "for 24 hours, workers that cannot run the job left it for one that can: retry it \
             once one runs. The last one said feature.module_off: the module is off here"
        );
        let later = jobs.at(at(last + DAY)).claim_jobs.execute(10).await;
        assert!(later.unwrap().is_empty());
    }

    /// Puts the one job that is due after `seconds` off for a second, with an
    /// error of `code`.
    async fn put_off(jobs: &Jobs, seconds: i64, code: &'static str) {
        let jobs = jobs.at(at(seconds));
        let claims = jobs.claim_jobs.execute(10).await.unwrap();
        assert_eq!(claims.len(), 1);
        let later = AppError::too_many_requests(code, "not yet", Duration::from_secs(1));
        let ended = jobs.finish_job.execute(&claims[0], Err(later)).await;
        let at = at(seconds + 1);
        assert_eq!(ended.unwrap(), Outcome::PutOff { at });
    }

    /// Only a worker that can run the job, and puts it off, starts the day
    /// again: one that had no turn for it, with its module off, does not.
    #[tokio::test]
    async fn a_job_that_found_no_turn_while_its_module_is_off_dies_after_the_same_day() {
        const DAY: i64 = 24 * 60 * 60;
        for (code, after_the_day) in [
            (NO_TURN_WHILE_OFF, Outcome::Dead),
            ("job.no_turn", Outcome::PutOff { at: at(DAY + 15) }),
            ("mail.busy", Outcome::PutOff { at: at(DAY + 15) }),
        ] {
            let jobs = Jobs::new();
            enqueue(&jobs, at(0)).await;
            leave(&jobs, 0).await;

            put_off(&jobs, 15, code).await;

            assert_eq!(leave(&jobs, DAY).await, after_the_day, "{code}");
        }
    }

    #[tokio::test]
    async fn a_job_put_off_after_a_failed_try_keeps_its_count_and_its_error() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let first = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        jobs.at(at(1))
            .finish_job
            .execute(&first[0], Err(internal("the store did not answer")))
            .await
            .unwrap();
        let second = jobs.at(at(60)).claim_jobs.execute(10).await.unwrap();

        jobs.at(at(60))
            .finish_job
            .execute(&second[0], Err(come_back_in(60)))
            .await
            .unwrap();

        let third = jobs.at(at(120)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(third[0].job().attempt(), 2, "the last its kind allows");
        let outcome = jobs
            .at(at(121))
            .finish_job
            .execute(&third[0], Err(internal("still down")))
            .await
            .unwrap();
        assert_eq!(outcome, Outcome::Dead);
        assert_eq!(jobs.dead_jobs().await[0].attempts, 2);
    }

    #[tokio::test]
    async fn a_try_whose_lease_ran_out_keeps_no_dead_job() {
        let jobs = Jobs::new();
        enqueue(&jobs, at(0)).await;
        let stale = jobs.at(at(0)).claim_jobs.execute(10).await.unwrap();
        // Its lease runs out, and another worker claims the job.
        let current = jobs.at(at(10_000)).claim_jobs.execute(10).await.unwrap();
        assert_eq!(current.len(), 1);

        jobs.at(at(10_001))
            .finish_job
            .execute(
                &stale[0],
                Err(AppError::not_found(
                    "files.not_found",
                    "no file has that id",
                )),
            )
            .await
            .unwrap();

        assert!(jobs.dead_jobs().await.is_empty(), "the other try holds it");
        jobs.at(at(10_002))
            .finish_job
            .execute(&current[0], Ok(()))
            .await
            .unwrap();
        assert!(
            jobs.at(at(20_000))
                .claim_jobs
                .execute(10)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
