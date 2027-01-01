use std::sync::Arc;

use jobs_domain::{QUEUING_HOLD, Schedules, TimeClaim};
use kernel::{Actor, AppError, Clock, FeatureFlags, NewJob, Schedule, ScheduledRun, Timestamp};
use uuid::Uuid;

use crate::Enqueued;

/// Looks whether a time of a schedule has come, and queues its job if so: one
/// for each time, however many instances look at the same moment (ADR 0225).
/// `framework` looks every second wherever workers run.
///
/// - A time that comes while the job of an earlier one waits, runs or is to be
///   tried again is left out: the job's unique key says so.
/// - Where nothing looked for a while, one job makes up for all the times that
///   were missed, and is for the newest.
/// - A schedule that no instance has seen before begins with its next time.
/// - While a schedule's feature is off, its times pass. While nothing can tell
///   whether it is on, they wait.
///
/// The instance that claims a time queues the job, then notes that it did. If
/// it stops in between, another claims the time a minute later. Where the first
/// job still waits or runs, it holds the unique key, so nothing more is queued.
/// Where it is over, it noted its time itself as it began
/// ([`TakeTurn`](crate::TakeTurn)). Only if that failed too does a second job
/// run for the same time.
///
/// Only the system looks, so it takes no actor (ADR 0033).
#[derive(Clone)]
pub struct QueueScheduledJob {
    schedules: Arc<dyn Schedules>,
    features: Arc<dyn FeatureFlags>,
    clock: Arc<dyn Clock>,
    /// What this instance claims times by, for as long as it runs.
    instance: Uuid,
}

/// What a look at a schedule found, and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Looked {
    /// No time has come since the last one that was dealt with.
    NothingDue,
    /// A time has come, and a job is queued for it.
    Queued,
    /// A time has come while the job of an earlier one waits, runs or is to be
    /// tried again: it gets none.
    LeftOut,
    /// A time has come while the schedule is off: it passed.
    Off,
    /// A time has come, and another instance is queuing its job. If that one
    /// stopped, a look finds the time free within a minute.
    Held,
}

/// What an instance knows of a schedule between two looks at it. A new one
/// asks the store.
#[derive(Debug, Default)]
pub struct Progress {
    /// Every time until this one is dealt with.
    done_until: Option<Timestamp>,
    /// What the store may not know yet: the time that this instance dealt
    /// with, and when it queued a job for it, if it did.
    unnoted: Option<(Timestamp, Option<Timestamp>)>,
}

impl QueueScheduledJob {
    pub fn new(
        schedules: Arc<dyn Schedules>,
        features: Arc<dyn FeatureFlags>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            schedules,
            features,
            clock,
            instance: Uuid::now_v7(),
        }
    }

    /// Looks at `schedule`, whose `progress` is what the look before left.
    /// `enqueue` queues the job, as [`EnqueueJob`](crate::EnqueueJob) does.
    ///
    /// It asks the store nothing while no time has come. Where it fails, the
    /// next look goes on from there, by this instance or by another.
    pub async fn execute<F>(
        &self,
        schedule: Schedule,
        progress: &mut Progress,
        enqueue: impl FnOnce(NewJob) -> F,
    ) -> Result<Looked, AppError>
    where
        F: Future<Output = Result<Enqueued, AppError>>,
    {
        let kind = schedule.kind().name();
        self.note(kind, progress).await?;
        let now = self.clock.now();
        let time = schedule.when().latest(now);
        if progress.done_until.is_some_and(|until| until >= time) {
            return Ok(Looked::NothingDue);
        }
        if !self.is_on(schedule).await? {
            self.schedules.pass(kind, time).await?;
            progress.done_until = Some(time);
            return Ok(Looked::Off);
        }
        let claimed = self
            .schedules
            .claim(kind, time, self.instance, now, now + QUEUING_HOLD)
            .await?;
        match claimed {
            TimeClaim::Taken => {}
            TimeClaim::Held => return Ok(Looked::Held),
            TimeClaim::Done(until) => {
                progress.done_until = Some(until);
                return Ok(Looked::NothingDue);
            }
        }
        let job = ScheduledRun { time }.job(schedule.kind())?;
        let (looked, queued_at) = match enqueue(job).await {
            Ok(Enqueued::New(id)) => {
                tracing::debug!(job.id = %id, job.kind = kind, %time, "queued a schedule's job");
                (Looked::Queued, Some(now))
            }
            Ok(Enqueued::Held(id)) => {
                tracing::info!(
                    job.id = %id,
                    job.kind = kind,
                    %time,
                    "left out a time of a schedule: the job of an earlier one waits, runs or is \
                     to be tried again"
                );
                (Looked::LeftOut, None)
            }
            Err(err) => {
                self.give_back(kind).await;
                return Err(err);
            }
        };
        progress.done_until = Some(time);
        progress.unnoted = Some((time, queued_at));
        if let Err(err) = self.note(kind, progress).await {
            tracing::warn!(
                error = ?err,
                job.kind = kind,
                %time,
                "could not note that a time of a schedule is dealt with; it is tried again. If \
                 this instance stops before that, another may queue a job for the time once more"
            );
        }
        Ok(looked)
    }

    async fn is_on(&self, schedule: Schedule) -> Result<bool, AppError> {
        match schedule.feature() {
            Some(feature) => self.features.check(&Actor::system(), feature).await,
            None => Ok(true),
        }
    }

    /// Tells the store what it may not know yet.
    async fn note(&self, kind: &str, progress: &mut Progress) -> Result<(), AppError> {
        if let Some((time, queued_at)) = progress.unnoted {
            self.schedules
                .note(kind, time, self.instance, queued_at)
                .await?;
            progress.unnoted = None;
        }
        Ok(())
    }

    /// Lets another instance queue the job, which this one could not: it may
    /// reach a queue that this one does not.
    async fn give_back(&self, kind: &str) {
        if let Err(err) = self.schedules.release(kind, self.instance).await {
            tracing::warn!(
                error = ?err,
                job.kind = kind,
                "could not give back a time of a schedule: another instance can claim it within \
                 a minute"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use kernel::{ErrorKind, Feature, TimeDelta, Weekday, When};

    use super::*;
    use crate::{
        Claim, Outcome,
        testing::{EACH_QUARTER, Jobs, SEND_SUMMARY, internal},
    };

    const DAILY_SUMMARY: Feature =
        Feature::new("orders:DailySummary", "Email each day's orders.").all_or_nothing();
    const DAILY: Schedule = Schedule::behind(DAILY_SUMMARY, SEND_SUMMARY, When::daily_at(6, 30));

    fn time(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    /// Friday 2027-01-01, at `hour`:`minute`.
    fn today(hour: i64, minute: i64) -> Timestamp {
        time("2027-01-01T00:00:00Z") + TimeDelta::minutes(60 * hour + minute)
    }

    /// The clock of a server, which a test sets.
    struct Told(Mutex<Timestamp>);

    impl Clock for Told {
        fn now(&self) -> Timestamp {
            *self.0.lock().unwrap()
        }
    }

    /// Whether every feature is on, or nobody can tell.
    struct Flag(Mutex<Option<bool>>);

    #[async_trait]
    impl FeatureFlags for Flag {
        async fn is_on(&self, _: &Actor, _: Feature) -> bool {
            unreachable!("off and unreadable are not the same here")
        }

        async fn is_on_for_anyone(&self, _: Feature) -> bool {
            unreachable!("the system asks")
        }

        async fn check(&self, actor: &Actor, _: Feature) -> Result<bool, AppError> {
            assert_eq!(*actor, Actor::system());
            let flag = *self.0.lock().unwrap();
            flag.ok_or_else(|| internal("the database does not answer"))
        }
    }

    /// A server that looks at schedules, among others that share its stores.
    struct Server<'a> {
        jobs: &'a Jobs,
        clock: Arc<Told>,
        flag: Arc<Flag>,
        looks: QueueScheduledJob,
        progress: Progress,
    }

    impl<'a> Server<'a> {
        /// One whose features are on.
        fn new(jobs: &'a Jobs) -> Self {
            Self::with(jobs, jobs.schedules.clone())
        }

        fn with(jobs: &'a Jobs, schedules: Arc<dyn Schedules>) -> Self {
            let clock = Arc::new(Told(Mutex::new(Timestamp::MIN)));
            let flag = Arc::new(Flag(Mutex::new(Some(true))));
            Self {
                jobs,
                looks: QueueScheduledJob::new(schedules, flag.clone(), clock.clone()),
                clock,
                flag,
                progress: Progress::default(),
            }
        }

        fn turn(&self, flag: Option<bool>) {
            *self.flag.0.lock().unwrap() = flag;
        }

        async fn try_to_look(
            &mut self,
            schedule: Schedule,
            now: Timestamp,
        ) -> Result<Looked, AppError> {
            *self.clock.0.lock().unwrap() = now;
            let enqueue = self.jobs.at(now).enqueue_job;
            self.looks
                .execute(schedule, &mut self.progress, |job| async move {
                    enqueue.execute_and_tell(job, None).await
                })
                .await
        }

        async fn look(&mut self, schedule: Schedule, now: Timestamp) -> Looked {
            self.try_to_look(schedule, now).await.unwrap()
        }
    }

    /// The one job that is due at `now`, claimed.
    async fn claim(jobs: &Jobs, now: Timestamp) -> Claim {
        let use_cases = jobs.at(now);
        let mut claims = use_cases.claim_jobs.execute(10).await.unwrap();
        assert_eq!(claims.len(), 1, "one job is due");
        claims.remove(0)
    }

    async fn end(
        jobs: &Jobs,
        now: Timestamp,
        claim: &Claim,
        with: Result<(), AppError>,
    ) -> Outcome {
        let use_cases = jobs.at(now);
        use_cases.finish_job.execute(claim, with).await.unwrap()
    }

    /// Runs the one job that is due at `now`, and returns the time it is for.
    async fn run(jobs: &Jobs, now: Timestamp) -> Timestamp {
        let claim = claim(jobs, now).await;
        let run: ScheduledRun = claim.job().payload().unwrap();
        assert_eq!(end(jobs, now, &claim, Ok(())).await, Outcome::Done);
        run.time
    }

    async fn nothing_due(jobs: &Jobs, now: Timestamp) {
        let use_cases = jobs.at(now);
        assert_eq!(use_cases.claim_jobs.execute(10).await.unwrap(), []);
    }

    #[tokio::test]
    async fn each_time_gets_one_job_however_many_servers_look_and_however_quick_it_is() {
        let jobs = Jobs::new();
        let mut servers = [0; 3].map(|_| Server::new(&jobs));
        for server in &mut servers {
            let looked = server.look(EACH_QUARTER, today(6, 0)).await;
            assert_eq!(looked, Looked::NothingDue, "it begins with its next time");
        }

        for minutes in [15, 30, 45] {
            let mut queued = 0;
            // Their clocks are up to 5 seconds apart.
            for (behind, server) in servers.iter_mut().enumerate() {
                let now = today(6, minutes) + TimeDelta::seconds(i64::try_from(behind).unwrap());
                match server.look(EACH_QUARTER, now).await {
                    Looked::Queued => {
                        queued += 1;
                        assert_eq!(run(&jobs, now).await, today(6, minutes));
                    }
                    looked => assert_eq!(looked, Looked::NothingDue),
                }
            }
            assert_eq!(queued, 1);
            servers.rotate_left(1);
        }
        nothing_due(&jobs, today(7, 0)).await;
    }

    #[tokio::test]
    async fn a_server_whose_clock_is_behind_queues_nothing_that_another_has() {
        let jobs = Jobs::new();
        let (mut ahead, mut behind) = (Server::new(&jobs), Server::new(&jobs));
        ahead.look(EACH_QUARTER, today(6, 0)).await;

        let first = ahead.look(EACH_QUARTER, today(6, 15)).await;
        assert_eq!(first, Looked::Queued);

        for now in [today(6, 11), today(6, 15)] {
            let looked = behind.look(EACH_QUARTER, now).await;
            assert_eq!(looked, Looked::NothingDue);
        }
    }

    #[tokio::test]
    async fn one_job_makes_up_for_the_times_that_were_missed_and_is_for_the_newest() {
        let jobs = Jobs::new();
        let mut server = Server::new(&jobs);
        server.look(EACH_QUARTER, today(6, 0)).await;
        drop(server);

        // No worker ran for a day: 96 times.
        let tomorrow = today(24 + 6, 7);
        let mut server = Server::new(&jobs);
        assert_eq!(server.look(EACH_QUARTER, tomorrow).await, Looked::Queued);
        assert_eq!(run(&jobs, tomorrow).await, today(24 + 6, 0));

        let looked = server.look(EACH_QUARTER, today(24 + 6, 14)).await;
        assert_eq!(looked, Looked::NothingDue);
        nothing_due(&jobs, today(24 + 6, 14)).await;
    }

    #[tokio::test]
    async fn a_time_is_left_out_while_the_job_before_waits_runs_or_is_tried_again() {
        let jobs = Jobs::new();
        let mut server = Server::new(&jobs);
        server.look(EACH_QUARTER, today(6, 0)).await;
        assert_eq!(
            server.look(EACH_QUARTER, today(6, 15)).await,
            Looked::Queued
        );

        let while_it_waits = server.look(EACH_QUARTER, today(6, 30)).await;
        let first = claim(&jobs, today(6, 31)).await;
        let while_it_runs = server.look(EACH_QUARTER, today(6, 45)).await;
        let failed = end(&jobs, today(6, 59), &first, Err(internal("down"))).await;
        assert!(matches!(failed, Outcome::Retried { .. }), "{failed:?}");
        let while_it_is_tried_again = server.look(EACH_QUARTER, today(7, 0)).await;

        for looked in [while_it_waits, while_it_runs, while_it_is_tried_again] {
            assert_eq!(looked, Looked::LeftOut);
        }
        let second = claim(&jobs, today(7, 5)).await;
        let run: ScheduledRun = second.job().payload().unwrap();
        assert_eq!(run.time, today(6, 15), "each try is for the same time");
        let died = end(&jobs, today(7, 6), &second, Err(internal("down"))).await;
        assert_eq!(died, Outcome::Dead);
        nothing_due(&jobs, today(7, 14)).await;
        assert_eq!(
            server.look(EACH_QUARTER, today(7, 15)).await,
            Looked::Queued,
            "the next one begins once it is dead"
        );
    }

    /// A store that takes no note of what was done.
    struct TakesNoNote {
        schedules: Arc<dyn Schedules>,
        for_now: Mutex<bool>,
    }

    impl TakesNoNote {
        fn of(jobs: &Jobs) -> Arc<Self> {
            Arc::new(Self {
                schedules: jobs.schedules.clone(),
                for_now: Mutex::new(true),
            })
        }
    }

    #[async_trait]
    impl Schedules for TakesNoNote {
        async fn claim(
            &self,
            kind: &str,
            time: Timestamp,
            by: Uuid,
            now: Timestamp,
            until: Timestamp,
        ) -> Result<TimeClaim, AppError> {
            self.schedules.claim(kind, time, by, now, until).await
        }

        async fn note(
            &self,
            kind: &str,
            time: Timestamp,
            by: Uuid,
            queued_at: Option<Timestamp>,
        ) -> Result<(), AppError> {
            if *self.for_now.lock().unwrap() {
                return Err(internal("the database does not answer"));
            }
            self.schedules.note(kind, time, by, queued_at).await
        }

        async fn release(&self, kind: &str, by: Uuid) -> Result<(), AppError> {
            self.schedules.release(kind, by).await
        }

        async fn pass(&self, kind: &str, time: Timestamp) -> Result<(), AppError> {
            self.schedules.pass(kind, time).await
        }

        async fn last_queued(&self, kinds: &[&str]) -> Result<Vec<(String, Timestamp)>, AppError> {
            self.schedules.last_queued(kinds).await
        }
    }

    /// No time is without its job, and no two run at once.
    #[tokio::test]
    async fn another_server_takes_over_from_one_that_stops_after_it_queued() {
        for over in [false, true] {
            let jobs = Jobs::new();
            let mut stops = Server::with(&jobs, TakesNoNote::of(&jobs));
            let mut other = Server::new(&jobs);
            other.look(DAILY, today(6, 0)).await;
            assert_eq!(stops.look(DAILY, today(6, 30)).await, Looked::Queued);
            drop(stops);
            if over {
                run(&jobs, today(6, 30)).await;
            }

            let within_a_minute = today(6, 31) - TimeDelta::seconds(1);
            assert_eq!(other.look(DAILY, within_a_minute).await, Looked::Held);
            let looked = other.look(DAILY, today(6, 31)).await;

            if over {
                assert_eq!(looked, Looked::Queued, "it may run twice");
            } else {
                assert_eq!(
                    looked,
                    Looked::LeftOut,
                    "it waits, so nothing more is queued"
                );
            }
            assert_eq!(run(&jobs, today(6, 32)).await, today(6, 30), "one waits");
            assert_eq!(other.look(DAILY, today(6, 32)).await, Looked::NothingDue);
        }
    }

    #[tokio::test]
    async fn another_server_takes_over_from_one_that_stops_before_it_queued() {
        let jobs = Jobs::new();
        let mut other = Server::new(&jobs);
        other.look(DAILY, today(6, 0)).await;
        let now = today(6, 30);
        let until = now + QUEUING_HOLD;
        let claimed = jobs
            .schedules
            .claim(SEND_SUMMARY.name(), now, Uuid::now_v7(), now, until);
        assert_eq!(claimed.await.unwrap(), TimeClaim::Taken);

        assert_eq!(other.look(DAILY, now).await, Looked::Held);
        assert_eq!(other.look(DAILY, until).await, Looked::Queued);

        assert_eq!(run(&jobs, until).await, today(6, 30));
    }

    #[tokio::test]
    async fn a_job_that_could_not_be_noted_is_not_queued_again() {
        let jobs = Jobs::new();
        let store = TakesNoNote::of(&jobs);
        let mut server = Server::with(&jobs, store.clone());
        server.look(EACH_QUARTER, today(6, 0)).await;
        assert_eq!(
            server.look(EACH_QUARTER, today(6, 15)).await,
            Looked::Queued
        );
        run(&jobs, today(6, 15)).await;

        let err = server.try_to_look(EACH_QUARTER, today(6, 16)).await;
        assert_eq!(err.unwrap_err().kind(), ErrorKind::Internal, "still down");
        *store.for_now.lock().unwrap() = false;
        let looked = server.look(EACH_QUARTER, today(6, 16)).await;

        assert_eq!(looked, Looked::NothingDue);
        nothing_due(&jobs, today(6, 16)).await;
        let mut other = Server::new(&jobs);
        let looked = other.look(EACH_QUARTER, today(6, 16)).await;
        assert_eq!(looked, Looked::NothingDue, "the store knows by now");
        assert_eq!(
            server.look(EACH_QUARTER, today(6, 30)).await,
            Looked::Queued
        );
    }

    #[tokio::test]
    async fn a_server_that_cannot_reach_the_queue_leaves_the_time_to_another() {
        let jobs = Jobs::new();
        let (mut server, mut other) = (Server::new(&jobs), Server::new(&jobs));
        other.look(DAILY, today(6, 0)).await;
        *server.clock.0.lock().unwrap() = today(6, 30);

        let down = server
            .looks
            .execute(DAILY, &mut server.progress, |_| async {
                Err(internal("the queue does not answer"))
            });
        assert_eq!(down.await.unwrap_err().kind(), ErrorKind::Internal);

        assert_eq!(other.look(DAILY, today(6, 30)).await, Looked::Queued);
        assert_eq!(server.look(DAILY, today(6, 30)).await, Looked::NothingDue);
    }

    #[tokio::test]
    async fn times_that_change_in_code_count_from_the_next_start() {
        let monthly = Schedule::always(SEND_SUMMARY, When::monthly_on(1, 6, 30));
        let hourly = Schedule::always(SEND_SUMMARY, When::every_minutes(60));
        let jobs = Jobs::new();
        Server::new(&jobs).look(monthly, today(6, 0)).await;
        let mut before = Server::new(&jobs);
        assert_eq!(before.look(monthly, today(6, 30)).await, Looked::Queued);
        run(&jobs, today(6, 30)).await;

        let mut after = Server::new(&jobs);
        let deployed = today(8, 10);
        assert_eq!(after.look(hourly, deployed).await, Looked::Queued);
        assert_eq!(run(&jobs, deployed).await, today(8, 0));

        // Both releases run for a while: the times of each count.
        assert_eq!(before.look(monthly, today(9, 0)).await, Looked::NothingDue);
        assert_eq!(after.look(hourly, today(9, 0)).await, Looked::Queued);
        run(&jobs, today(9, 0)).await;
        let next = time("2027-02-01T06:30:00Z");
        assert_eq!(before.look(monthly, next).await, Looked::Queued);
        assert_eq!(run(&jobs, next).await, next);
        assert_eq!(after.look(hourly, next).await, Looked::NothingDue);
    }

    #[tokio::test]
    async fn the_times_of_a_schedule_that_is_off_pass() {
        let jobs = Jobs::new();
        let mut server = Server::new(&jobs);
        server.turn(Some(false));
        assert_eq!(server.look(DAILY, today(6, 0)).await, Looked::Off);
        assert_eq!(server.look(DAILY, today(6, 1)).await, Looked::NothingDue);
        assert_eq!(server.look(DAILY, today(6, 30)).await, Looked::Off);

        // Another has not looked since: it, too, makes up for nothing.
        server.turn(Some(true));
        let mut other = Server::new(&jobs);
        for server in [&mut server, &mut other] {
            let looked = server.look(DAILY, today(6, 31)).await;
            assert_eq!(looked, Looked::NothingDue);
        }
        let tomorrow = today(24 + 6, 30);
        assert_eq!(server.look(DAILY, tomorrow).await, Looked::Queued);
        assert_eq!(run(&jobs, tomorrow).await, tomorrow);

        server.turn(Some(false));
        let day_after = tomorrow + TimeDelta::days(1);
        assert_eq!(server.look(DAILY, day_after).await, Looked::Off);
        nothing_due(&jobs, day_after).await;
    }

    #[tokio::test]
    async fn while_nobody_can_tell_whether_a_schedule_is_on_its_time_waits() {
        let jobs = Jobs::new();
        let mut server = Server::new(&jobs);
        server.look(DAILY, today(6, 0)).await;

        server.turn(None);
        for minute in [30, 31] {
            let err = server.try_to_look(DAILY, today(6, minute)).await;
            assert_eq!(err.unwrap_err().kind(), ErrorKind::Internal);
        }
        nothing_due(&jobs, today(6, 31)).await;

        server.turn(Some(true));
        assert_eq!(server.look(DAILY, today(6, 32)).await, Looked::Queued);
        assert_eq!(run(&jobs, today(6, 32)).await, today(6, 30));
        server.turn(None);
        let always = server.look(EACH_QUARTER, today(6, 45)).await;
        assert_eq!(always, Looked::Queued, "which has no flag to ask for");
    }

    #[tokio::test]
    async fn a_schedule_by_the_week_goes_by_its_day() {
        let weekly = Schedule::always(SEND_SUMMARY, When::weekly_on(Weekday::Monday, 6, 30));
        let jobs = Jobs::new();
        let mut server = Server::new(&jobs);
        server.look(weekly, today(6, 0)).await;

        // From Friday to Sunday.
        for days in 0..3 {
            let looked = server.look(weekly, today(days * 24 + 6, 30)).await;
            assert_eq!(looked, Looked::NothingDue);
        }

        let monday = today(3 * 24 + 6, 30);
        assert_eq!(server.look(weekly, monday).await, Looked::Queued);
    }
}
