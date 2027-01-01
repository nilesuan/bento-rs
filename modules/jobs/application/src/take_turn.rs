use std::{sync::Arc, time::Duration};

use jobs_domain::{JobCatalog, Run, Schedules, Turn};
use kernel::{AppError, Clock, Job, JobKind, NewJob, ScheduledRun, TimeDelta, Timestamp};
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
#[derive(Clone)]
pub struct TakeTurn {
    schedules: Arc<dyn Schedules>,
    catalog: Arc<JobCatalog>,
    clock: Arc<dyn Clock>,
}

/// What a job that a schedule queues itself carries: its time, as each
/// [`ScheduledRun`], and that the schedule queued it. One that a use case
/// queues does not say so.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OwnRun {
    time: Timestamp,
    #[serde(default)]
    by_schedule: bool,
}

impl OwnRun {
    /// The job of `kind` for `time`, unique by the key of every
    /// [`ScheduledRun`].
    pub(crate) fn job(kind: JobKind, time: Timestamp) -> Result<NewJob, AppError> {
        let asked_for = ScheduledRun { time }.job(kind)?;
        let by_schedule = true;
        let own = NewJob::new(kind, &Self { time, by_schedule })?;
        Ok(match asked_for.unique_key() {
            Some(key) => own.unique_by(key),
            None => own,
        })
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

    /// Runs `claim`'s job with `run`, once it is its turn, and returns what
    /// that returns. Any job is run at once whose kind runs on no schedule, or
    /// that carries no time, and so is not for one.
    ///
    /// Without running it, this returns:
    /// - success, where another job has begun since, and stands for this one;
    /// - an error that puts it off for some seconds, with no try counted,
    ///   where another run goes, or the store of schedules does not answer.
    ///
    /// A job that runs for a newer time than its own carries that one from
    /// here on, in `claim` too: it goes back to the queue with it, and an
    /// admin who retries it once it is dead has it run for the same.
    pub async fn execute<F>(
        &self,
        claim: &mut Claim,
        run: impl FnOnce(Job) -> F,
    ) -> Result<(), AppError>
    where
        F: Future<Output = Result<(), AppError>>,
    {
        let kind = claim.kind;
        let Some(this) = self.run_of(claim) else {
            return run(claim.job()).await;
        };
        let Some(time) = self.begin(kind, this).await? else {
            return Ok(());
        };
        let told = if time == this.time {
            Ok(())
        } else {
            OwnRun::job(kind, time).map(|own| claim.job.carry(own.payload()))
        };
        let ended = match told {
            Ok(()) => run(claim.job()).await,
            Err(err) => Err(err),
        };
        self.end(kind, this.id).await;
        ended
    }

    /// The run that this try of `claim`'s job is, if it is for a time of a
    /// schedule.
    fn run_of(&self, claim: &Claim) -> Option<Run> {
        if !self.catalog.runs_on_a_schedule(claim.kind.name()) {
            return None;
        }
        let (job, carried) = (claim.job.job(), claim.job().payload::<OwnRun>().ok()?);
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
    use kernel::Actor;

    use super::*;
    use crate::{
        Enqueued, Outcome,
        testing::{DELETE_CONTENT, Falters, Jobs, SEND_SUMMARY, at, internal},
    };

    const HOUR: TimeDelta = TimeDelta::hours(1);

    /// Queues the job for `time`, when that comes, as the schedule of
    /// [`SEND_SUMMARY`] does, and notes that.
    async fn queue(jobs: &Jobs, time: Timestamp) -> Uuid {
        let job = OwnRun::job(SEND_SUMMARY, time).unwrap();
        let enqueue = jobs.at(time).enqueue_job;
        let queued = enqueue.execute_and_tell(job, None).await.unwrap();
        assert!(matches!(queued, Enqueued::New(_)), "{queued:?}");
        come(jobs, time).await;
        queued.id()
    }

    /// Has the queue hold the job for `time`, due then, whoever has the key of
    /// the schedule: as when it took one and its answer was lost.
    async fn push(jobs: &Jobs, time: Timestamp) {
        let job = OwnRun::job(SEND_SUMMARY, time).unwrap();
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
            ready(handled)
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
            Ok(())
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
            Err(internal("down"))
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
        /// What a use case may say beside the time.
        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Again {
            time: Timestamp,
            shop: String,
        }

        let (jobs, now) = (Jobs::new(), at(900));
        queue(&jobs, now).await;
        let mut own = claim(&jobs, now).await.remove(0);
        let ran = run(&jobs, now, &mut own, Ok(())).await;
        assert_eq!(ran, (Some(now), Outcome::Done));

        let one_now = ScheduledRun { time: at(899) };
        ask_for(&jobs, now, one_now.job(SEND_SUMMARY).unwrap()).await;
        let mut asked_for = claim(&jobs, now).await.remove(0);
        let ran = run(&jobs, now, &mut asked_for, Ok(())).await;
        assert_eq!(ran, (Some(at(899)), Outcome::Done));

        let (time, shop) = (at(-86_400), "north".to_owned());
        let again = Again { time, shop };
        ask_for(&jobs, now, NewJob::new(SEND_SUMMARY, &again).unwrap()).await;
        let mut asked_for = claim(&jobs, now).await.remove(0);
        let mut carried = None;
        let turn = jobs.at(now).take_turn;
        let turn = turn.execute(&mut asked_for, |job| {
            carried = Some(job.payload::<Again>().unwrap());
            ready(Ok(()))
        });
        turn.await.unwrap();
        assert_eq!(carried, Some(again));
    }

    #[tokio::test]
    async fn any_other_job_runs_at_once() {
        let jobs = Jobs::new();
        queue(&jobs, at(0)).await;
        let of_no_schedule = NewJob::new(DELETE_CONTENT, &ScheduledRun { time: at(0) });
        ask_for(&jobs, at(0), of_no_schedule.unwrap()).await;
        let for_no_time = NewJob::new(SEND_SUMMARY, &"north");
        ask_for(&jobs, at(0), for_no_time.unwrap()).await;
        let mut claims = claim(&jobs, at(0)).await;
        let (first, others) = claims.split_first_mut().unwrap();
        assert_eq!(others.len(), 2);

        let take_turn = jobs.at(at(0)).take_turn;
        let goes = take_turn.execute(first, |_| async {
            for other in others {
                let mut ran = false;
                let turn = take_turn.execute(other, |_| {
                    ran = true;
                    ready(Ok(()))
                });
                turn.await?;
                assert!(ran, "{other:?}");
            }
            Ok(())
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

        let ended = take_turn.execute(&mut claim, |_| ready(Ok(())));

        assert_eq!(ended.await.map_err(|err| err.to_string()), Ok(()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_run_whose_worker_stopped_gives_way_once_its_try_would_have_timed_out() {
        let jobs = Jobs::new();
        queue(&jobs, at(0)).await;
        let mut stopped = claim(&jobs, at(0)).await.remove(0);
        let take_turn = jobs.at(at(0)).take_turn;
        let goes = take_turn.execute(&mut stopped, |_| pending());
        let goes = tokio::time::timeout(Duration::from_secs(1), goes).await;
        assert!(goes.is_err(), "it goes until its worker stops");

        let asked_for = ScheduledRun { time: at(1) };
        let asked_for = NewJob::new(SEND_SUMMARY, &asked_for).unwrap();
        ask_for(&jobs, at(1), asked_for).await;
        let over = TimeDelta::from_std(SEND_SUMMARY.timeout() + LEASE_GRACE).unwrap();
        let before = at(0) + over - TimeDelta::seconds(10);
        let mut next = claim(&jobs, before).await.remove(0);
        assert_eq!(run(&jobs, before, &mut next, Ok(())).await, waits(before));

        let now = at(0) + over;
        let mut next = claim(&jobs, now).await.remove(0);
        let ran = run(&jobs, now, &mut next, Ok(())).await;
        assert_eq!(ran, (Some(at(1)), Outcome::Done));
    }
}
