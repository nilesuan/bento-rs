use std::{sync::Arc, time::Duration};

use jobs_domain::{JobCatalog, Run, Schedules, Turn};
use kernel::{AppError, Clock, Job, JobKind, NewJob, TenantId, TimeDelta, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Claim, LEASE_GRACE};

/// How long a job of a schedule is put off while another run of it goes, or
/// while nothing can tell whether it may run.
pub const ASK_AGAIN_AFTER: Duration = Duration::from_secs(10);

/// Runs the jobs of a schedule one at a time, and one for all that wait
/// (ADR 0225). `framework` runs each try of every job through it.
///
/// The schedule's unique key keeps a second job from being queued beside the
/// first, but a queue can hold more than one all the same:
///
/// - It took a job, and its answer was lost, so the scheduler queued another. A
///   RabbitMQ broker that was short of memory takes all that it held back at
///   once.
/// - A job waited for a worker for so long that its key expired, and the next
///   time got one too.
/// - An admin retries a dead one, or a use case queued one without the key.
///
/// So the schedule's row, and not the key, says which run goes
/// ([`Schedules::begin_run`]). Another waits until it ends. Of the jobs that
/// the schedule queued itself, the first to begin runs for the newest time that
/// has come, and the others until then are dropped: each has had a run that
/// began after its time. One that somebody asked for runs for its own time,
/// whatever else ran.
///
/// A kind that runs on a schedule may be queued for other work too. A job that
/// carries anything but the time of a run ([`RunPayload`]), or that works for a
/// tenant, has nothing to do with the schedule, and runs at once.
#[derive(Clone)]
pub struct TakeTurn {
    schedules: Arc<dyn Schedules>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

/// How a try went, as whoever ran it tells [`TakeTurn::execute`].
#[derive(Debug)]
pub enum Tried {
    /// It came to its end, with this.
    Ended(Result<(), AppError>),
    /// It was stopped before that, because of this. What it began may go on for
    /// a while: a statement in a database does, and work on a thread of its own.
    Stopped(AppError),
}

/// What the job of a run of a schedule carries: the time that it is for, as
/// each [`ScheduledRun`](kernel::ScheduledRun), and whether the schedule queued
/// it itself. One that a use case queues does not say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
// A job with a field more is for other work, whatever time it names.
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RunPayload {
    pub time: Timestamp,
    #[serde(default)]
    pub by_schedule: bool,
}

impl RunPayload {
    /// What `payload` says of the run that a job of `kind` with it is, or
    /// `None` if it is none: the kind runs on no schedule, or the job is for
    /// other work. One that works for `tenant` is, whatever it carries: a
    /// schedule is the deployment's, and its runs are to wait for no tenant's.
    pub(crate) fn of(
        catalog: &JobCatalog,
        kind: &str,
        payload: &str,
        tenant: Option<TenantId>,
    ) -> Option<Self> {
        if tenant.is_some() || !catalog.runs_on_a_schedule(kind) {
            return None;
        }
        serde_json::from_str(payload).ok()
    }

    /// The job that the schedule of `kind` queues for `time`. While it waits,
    /// runs or is to be tried again, its key keeps the next one from being
    /// queued, and holds back nothing that somebody else queues.
    pub(crate) fn job(kind: JobKind, time: Timestamp) -> Result<NewJob, AppError> {
        let own = Self {
            time,
            by_schedule: true,
        };
        Ok(NewJob::new(kind, &own)?.unique_by("by its schedule"))
    }
}

impl TakeTurn {
    pub fn new(
        schedules: Arc<dyn Schedules>,
        catalog: Arc<JobCatalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            schedules,
            catalog,
            clock,
        }
    }

    /// Whether `claim`'s job is a run of a schedule, and not for other work.
    pub fn is_a_run(&self, claim: &Claim) -> bool {
        self.run_of(claim).is_some()
    }

    /// Runs `claim`'s job with `run`, once it is its turn, and returns what
    /// came of that. One that is no [run of a schedule](Self::is_a_run) runs at
    /// once.
    ///
    /// Without running it, this returns:
    /// - success, where another job has begun since, and stands for this one;
    /// - an error that puts it off for some seconds, with no try counted,
    ///   where another run goes, or the store of schedules does not answer.
    ///
    /// A job that runs for a newer time than its own carries that one from
    /// here on, in `claim` too: it goes back to the queue with it, and an
    /// admin who retries it once it is dead has it run for the same. So ask
    /// whatever else may put it off before this, and have `run` begin at once.
    ///
    /// The next run may begin as soon as this one has ended. After one that was
    /// [stopped](Tried::Stopped) it waits for [`LEASE_GRACE`] more.
    pub async fn execute<F>(
        &self,
        claim: &mut Claim,
        run: impl FnOnce(Job) -> F,
    ) -> Result<(), AppError>
    where
        F: Future<Output = Tried>,
    {
        let kind = claim.kind;
        let Some(this) = self.run_of(claim) else {
            return match run(claim.job()).await {
                Tried::Ended(ended) => ended,
                Tried::Stopped(why) => Err(why),
            };
        };
        let Some(time) = self.begin(kind, this).await? else {
            return Ok(());
        };
        let told = if time == this.time {
            Ok(())
        } else {
            RunPayload::job(kind, time).map(|own| claim.job.carry(own.payload()))
        };
        let tried = match told {
            Ok(()) => run(claim.job()).await,
            Err(err) => Tried::Ended(Err(err)),
        };
        match tried {
            Tried::Ended(ended) => {
                self.end(kind, this.id).await;
                ended
            }
            // Until its hold is over, the row keeps the next one from beginning
            // beside what is left of it.
            Tried::Stopped(why) => Err(why),
        }
    }

    /// The run that this try of `claim`'s job is, if it is for a time of a
    /// schedule.
    fn run_of(&self, claim: &Claim) -> Option<Run> {
        let job = claim.job.job();
        let carried = RunPayload::of(&self.catalog, job.kind(), job.payload(), job.tenant())?;
        // A dead job has lost its key: an admin who retries it asks for it.
        let own = carried.by_schedule && job.unique_key().is_some();
        Some(Run {
            id: Uuid::now_v7(),
            job: job.id(),
            time: carried.time,
            queued_at: own.then(|| job.enqueued_at()),
        })
    }

    /// Begins `run`, of the schedule of `kind`, and returns the time that it is
    /// for, or `None` where another job stands for its job. Fails, so as to put
    /// the job off, where it is not its turn, or nothing can tell.
    async fn begin(&self, kind: JobKind, run: Run) -> Result<Option<Timestamp>, AppError> {
        // The worker stops a try that takes longer than its kind's timeout.
        let hold = TimeDelta::from_std(kind.timeout() + LEASE_GRACE).map_err(AppError::internal)?;
        let now = self.clock.now();
        match self.schedules.begin_run(kind.name(), run, now, hold).await {
            Ok(Turn::Begun(time)) => Ok(Some(time)),
            Ok(Turn::Busy) => Err(wait("another run of its schedule goes")),
            Ok(Turn::StoodFor(other)) => {
                tracing::info!(
                    other.id = %other,
                    "dropped a job of a schedule at its turn: another has begun since, for the \
                     same time or a newer one, and stands for both"
                );
                Ok(None)
            }
            Err(err) => {
                tracing::warn!(
                    error = ?err,
                    "could not tell whether another run of the schedule goes; the job is put off \
                     for some seconds"
                );
                Err(wait("nothing can tell whether another run goes"))
            }
        }
    }

    /// Ends the run `id` of the schedule of `kind`, so that the next may begin.
    async fn end(&self, kind: JobKind, id: Uuid) {
        if let Err(err) = self.schedules.end_run(kind.name(), id).await {
            tracing::warn!(
                error = ?err,
                "could not note that a run of a schedule has ended; it is tried again for a few \
                 minutes. Until then, or until the run would have timed out, the next one waits"
            );
        }
    }
}

/// Puts a job off because of `why`.
fn wait(why: &str) -> AppError {
    AppError::too_many_requests("job.not_its_turn", why, ASK_AGAIN_AFTER)
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};

    use jobs_domain::{JobId, JobQueue as _, KEY_HOLD, QueuedJob, UniqueKey};
    use kernel::{Actor, ScheduledRun};

    use super::*;
    use crate::{
        Enqueued, Outcome,
        testing::{DELETE_CONTENT, Falters, Jobs, SEND_SUMMARY, at, internal},
    };

    const HOUR: TimeDelta = TimeDelta::hours(1);

    /// Queues the job for `time`, when that comes, as the schedule of
    /// [`SEND_SUMMARY`] does, and notes that.
    async fn queue(jobs: &Jobs, time: Timestamp) -> Uuid {
        let job = RunPayload::job(SEND_SUMMARY, time).unwrap();
        let enqueue = jobs.at(time).enqueue_job;
        let queued = enqueue.execute_and_tell(job, None).await.unwrap();
        assert!(matches!(queued, Enqueued::New(_)), "{queued:?}");
        come(jobs, time).await;
        queued.id()
    }

    /// Has the queue hold the job for `time`, due then, whoever has the key of
    /// the schedule: as when it took one and its answer was lost.
    async fn push(jobs: &Jobs, time: Timestamp) {
        let job = RunPayload::job(SEND_SUMMARY, time).unwrap();
        let (id, key) = (JobId::generate(), job.unique_key().map(UniqueKey::of));
        let queued = QueuedJob::new(id, SEND_SUMMARY.name(), job.payload(), time, time, None);
        let pushed = jobs.queue.push(&queued.with_unique_key(key)).await;
        assert!(pushed.unwrap());
    }

    /// Has the schedule of [`SEND_SUMMARY`] be done until `time`.
    async fn come(jobs: &Jobs, time: Timestamp) {
        let kind = SEND_SUMMARY.name();
        jobs.schedules.pass(kind, time).await.unwrap();
    }

    /// Queues `job` at `now`, as a use case does.
    async fn ask_for(jobs: &Jobs, now: Timestamp, job: NewJob) -> Uuid {
        let enqueue = jobs.at(now).enqueue_job;
        enqueue.execute(job, None).await.unwrap()
    }

    /// The jobs due at `now`, claimed, in the order that they were queued.
    async fn claim(jobs: &Jobs, now: Timestamp) -> Vec<Claim> {
        jobs.at(now).claim_jobs.execute(10).await.unwrap()
    }

    fn time_of(job: &Job) -> Timestamp {
        job.payload::<ScheduledRun>().unwrap().time
    }

    /// Runs `claim`'s job with `handled`, if it is its turn at `now`. Returns
    /// the time that it ran for, if it did, and what came of it.
    async fn run(
        jobs: &Jobs,
        now: Timestamp,
        claim: &mut Claim,
        handled: Result<(), AppError>,
    ) -> (Option<Timestamp>, Outcome) {
        let (use_cases, mut ran_for) = (jobs.at(now), None);
        let turn = use_cases.take_turn.execute(claim, |job| {
            ran_for = Some(time_of(&job));
            ready(Tried::Ended(handled))
        });
        let ended = turn.await;
        let outcome = use_cases.finish_job.execute(claim, ended).await;
        (ran_for, outcome.unwrap())
    }

    /// Put off for 10 seconds, not tried.
    fn waits(now: Timestamp) -> (Option<Timestamp>, Outcome) {
        let at = now + TimeDelta::seconds(10);
        (None, Outcome::PutOff { at })
    }

    #[tokio::test]
    async fn of_the_copies_of_a_job_one_runs() {
        let jobs = Jobs::new();
        for _ in 0..3 {
            push(&jobs, at(0)).await;
        }
        let mut claims = claim(&jobs, at(1)).await;
        let [first, second, third] = &mut claims[..] else {
            panic!("three wait")
        };

        let take_turn = jobs.at(at(1)).take_turn;
        let goes = take_turn.execute(first, |_| async {
            let while_it_goes = run(&jobs, at(1), second, Ok(())).await;
            assert_eq!(while_it_goes, (None, Outcome::Done));
            Tried::Ended(Ok(()))
        });
        goes.await.unwrap();
        let once_it_is_over = run(&jobs, at(2), third, Ok(())).await;
        assert_eq!(once_it_is_over, (None, Outcome::Done));
    }

    #[tokio::test]
    async fn while_one_job_goes_the_next_waits_and_then_goes_too() {
        let jobs = Jobs::new();
        push(&jobs, at(0)).await;
        let mut first = claim(&jobs, at(10)).await.remove(0);
        let take_turn = jobs.at(at(10)).take_turn;
        let goes = take_turn.execute(&mut first, |_| async {
            push(&jobs, at(60)).await;
            let mut next = claim(&jobs, at(61)).await.remove(0);
            let while_it_goes = run(&jobs, at(61), &mut next, Ok(())).await;
            assert_eq!(while_it_goes, waits(at(61)));
            Tried::Ended(Err(internal("down")))
        });
        // Its run ends, whatever comes of it.
        let failed = goes.await.unwrap_err();
        assert_eq!(failed.retry_after(), None, "{failed:?}");

        let mut next = claim(&jobs, at(71)).await.remove(0);
        assert_eq!(next.job().attempt(), 1, "it was not tried");
        let once_it_is_over = run(&jobs, at(71), &mut next, Ok(())).await;
        assert_eq!(once_it_is_over, (Some(at(60)), Outcome::Done));
    }

    /// Else the jobs that wait for hours would each make way for the next, and
    /// none run.
    #[tokio::test]
    async fn the_first_of_those_that_waited_for_hours_runs_for_the_newest_time() {
        let jobs = Jobs::new();
        let first = queue(&jobs, at(0)).await;
        let newest = at(0) + KEY_HOLD;
        queue(&jobs, newest).await;
        let now = newest + TimeDelta::minutes(5);
        let mut claims = claim(&jobs, now).await;
        let [waited, other] = &mut claims[..] else {
            panic!("two wait")
        };
        assert_eq!(waited.job().id(), first);

        let (ran_for, outcome) = run(&jobs, now, waited, Err(internal("down"))).await;
        assert_eq!(ran_for, Some(newest));
        assert!(matches!(outcome, Outcome::Retried { .. }), "{outcome:?}");
        let made_way = run(&jobs, now, other, Ok(())).await;
        assert_eq!(made_way, (None, Outcome::Done));

        // Each try is for the same, and so is one that an admin asks for.
        let later = now + HOUR;
        come(&jobs, later).await;
        let mut again = claim(&jobs, later).await.remove(0);
        let last = run(&jobs, later, &mut again, Err(internal("down"))).await;
        assert_eq!(last, (Some(newest), Outcome::Dead));
        let retry = jobs.at(later).retry_dead_job;
        retry.execute(&Actor::system(), first).await.unwrap();
        let mut retried = claim(&jobs, later).await.remove(0);
        assert_eq!(retried.job().id(), first);
        let ran = run(&jobs, later, &mut retried, Ok(())).await;
        assert_eq!(ran, (Some(newest), Outcome::Done));
    }

    #[tokio::test]
    async fn a_job_that_somebody_asked_for_runs_for_its_own_time_whatever_ran() {
        let (jobs, now) = (Jobs::new(), at(900));
        queue(&jobs, now).await;
        let mut own = claim(&jobs, now).await.remove(0);
        let ran = run(&jobs, now, &mut own, Ok(())).await;
        assert_eq!(ran, (Some(now), Outcome::Done));

        for time in [at(899), at(-86_400)] {
            let run_it = ScheduledRun { time };
            ask_for(&jobs, now, run_it.job(SEND_SUMMARY).unwrap()).await;
            let mut asked_for = claim(&jobs, now).await.remove(0);
            let ran = run(&jobs, now, &mut asked_for, Ok(())).await;
            assert_eq!(ran, (Some(time), Outcome::Done));
        }
    }

    /// Nor does such a job keep the schedule's next time from its own.
    #[tokio::test]
    async fn a_job_that_somebody_asked_for_waits_its_turn_beside_the_schedules_own() {
        let jobs = Jobs::new();
        let asked_for = || ScheduledRun { time: at(30) }.job(SEND_SUMMARY).unwrap();
        let first = ask_for(&jobs, at(30), asked_for()).await;
        let twice = ask_for(&jobs, at(31), asked_for()).await;
        assert_eq!(twice, first, "a button that is pressed twice");
        queue(&jobs, at(60)).await;
        let mut claims = claim(&jobs, at(60)).await;
        let [asked_for, own] = &mut claims[..] else {
            panic!("two wait")
        };

        let take_turn = jobs.at(at(60)).take_turn;
        let goes = take_turn.execute(asked_for, |_| async {
            assert_eq!(run(&jobs, at(60), own, Ok(())).await, waits(at(60)));
            Tried::Ended(Ok(()))
        });
        goes.await.unwrap();

        let mut own = claim(&jobs, at(70)).await.remove(0);
        let ran = run(&jobs, at(70), &mut own, Ok(())).await;
        assert_eq!(ran, (Some(at(60)), Outcome::Done));
    }

    #[tokio::test]
    async fn a_job_for_other_work_runs_at_once() {
        /// Work of the same kind, for one shop.
        #[derive(Serialize)]
        struct OfAShop {
            time: Timestamp,
            shop: &'static str,
        }

        let jobs = Jobs::new();
        queue(&jobs, at(0)).await;
        let (time, shop) = (at(0), "north");
        let run = ScheduledRun { time };
        // What a tenant's request asks for is that tenant's alone.
        let of_a_tenant = run.job(SEND_SUMMARY).unwrap();
        for job in [
            NewJob::new(DELETE_CONTENT, &run).unwrap(),
            NewJob::new(SEND_SUMMARY, &shop).unwrap(),
            NewJob::new(SEND_SUMMARY, &OfAShop { time, shop }).unwrap(),
            of_a_tenant.in_tenant(TenantId::generate()),
        ] {
            ask_for(&jobs, at(0), job).await;
        }
        let mut claims = claim(&jobs, at(0)).await;
        let (first, others) = claims.split_first_mut().unwrap();
        assert_eq!(others.len(), 4);

        let take_turn = jobs.at(at(0)).take_turn;
        assert!(take_turn.is_a_run(first));
        let goes = take_turn.execute(first, |_| async {
            for other in others {
                assert!(!take_turn.is_a_run(other), "{other:?}");
                let mut ran = false;
                let turn = take_turn.execute(other, |_| {
                    ran = true;
                    ready(Tried::Ended(Ok(())))
                });
                turn.await.unwrap();
                assert!(ran, "{other:?}");
            }
            Tried::Ended(Ok(()))
        });
        goes.await.unwrap();
    }

    /// An outage would otherwise use up every try within minutes.
    #[tokio::test]
    async fn where_nothing_can_tell_the_job_waits_and_keeps_its_tries() {
        let jobs = Jobs::new();
        queue(&jobs, at(0)).await;
        let store = Falters::new(&jobs, &["begin_run"]);
        let mut now = at(0);
        for _ in 0..3 {
            let mut claim = claim(&jobs, now).await.remove(0);
            let use_cases = jobs.at(now);
            let take_turn = TakeTurn {
                schedules: store.clone(),
                ..use_cases.take_turn
            };
            let turn = take_turn.execute(&mut claim, |_| async { panic!("it ran") });
            let asked = turn.await;
            let outcome = use_cases.finish_job.execute(&claim, asked).await;
            now += TimeDelta::seconds(10);
            assert_eq!(outcome.unwrap(), Outcome::PutOff { at: now });
        }

        let mut claim = claim(&jobs, now).await.remove(0);
        assert_eq!(claim.job().attempt(), 1);
        let (ran_for, _) = run(&jobs, now, &mut claim, Ok(())).await;
        assert_eq!(ran_for, Some(at(0)));
    }

    #[tokio::test]
    async fn what_came_of_a_run_counts_though_its_end_could_not_be_noted() {
        let jobs = Jobs::new();
        queue(&jobs, at(0)).await;
        let mut claim = claim(&jobs, at(0)).await.remove(0);
        let take_turn = TakeTurn {
            schedules: Falters::new(&jobs, &["end_run"]),
            ..jobs.at(at(0)).take_turn
        };

        let ended = take_turn.execute(&mut claim, |_| ready(Tried::Ended(Ok(()))));

        assert_eq!(ended.await.map_err(|err| err.to_string()), Ok(()));
    }

    /// A worker that was killed says nothing more of its run. One that stopped
    /// a run for taking too long cannot tell whether all of it has stopped.
    #[tokio::test(start_paused = true)]
    async fn a_run_that_did_not_end_gives_way_once_it_is_sure_to_be_over() {
        for killed in [true, false] {
            let jobs = Jobs::new();
            queue(&jobs, at(0)).await;
            let mut stopped = claim(&jobs, at(0)).await.remove(0);
            let take_turn = jobs.at(at(0)).take_turn;
            if killed {
                let goes = take_turn.execute(&mut stopped, |_| pending());
                let goes = tokio::time::timeout(Duration::from_secs(1), goes).await;
                assert!(goes.is_err(), "it goes until its worker stops");
            } else {
                let too_long = || ready(Tried::Stopped(internal("it took too long")));
                let tried = take_turn.execute(&mut stopped, |_| too_long()).await;
                let outcome = jobs.at(at(0)).finish_job.execute(&stopped, tried).await;
                assert!(matches!(outcome.unwrap(), Outcome::Retried { .. }));
            }

            let asked_for = ScheduledRun { time: at(1) };
            ask_for(&jobs, at(1), asked_for.job(SEND_SUMMARY).unwrap()).await;
            let over = TimeDelta::from_std(SEND_SUMMARY.timeout() + LEASE_GRACE).unwrap();
            let before = at(0) + over - TimeDelta::seconds(10);
            for mut next in claim(&jobs, before).await {
                assert_eq!(run(&jobs, before, &mut next, Ok(())).await, waits(before));
            }

            let now = at(0) + over;
            let mut ran_for = Vec::new();
            for mut next in claim(&jobs, now).await {
                let (time, outcome) = run(&jobs, now, &mut next, Ok(())).await;
                assert_eq!(outcome, Outcome::Done);
                ran_for.extend(time);
            }
            ran_for.sort();
            // The lease of one whose worker was killed lasts for longer yet.
            let after_it = if killed {
                vec![at(1)]
            } else {
                vec![at(0), at(1)]
            };
            assert_eq!(ran_for, after_it);
        }
    }
}
