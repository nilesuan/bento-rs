//! Queues the jobs of what runs on a schedule (ADR 0225): the
//! [`Scheduler`] looks every second, wherever workers run, whether a time of
//! one has come. However many processes look, the jobs module queues one job
//! for each time: see [`QueueScheduledJob`].
//!
//! [`QueueScheduledJob`]: jobs_application::QueueScheduledJob

use std::{error::Error as _, panic::resume_unwind, sync::Arc, time::Duration};

use jobs_application::{Looked, Progress, QueueScheduledJob};
use kernel::{Actor, AppError, FeatureFlags, JobKind, Schedule};
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Meter},
};
use tokio::{sync::watch, task::JoinSet};

use crate::{Heartbeat, Modules, jobs::TracedJobs, retention::Timer, tenants::for_the_deployment};

/// How often each process looks whether a time of a schedule has come. It
/// asks the clock alone, until one has.
pub const LOOK_INTERVAL: Duration = Duration::from_secs(1);

/// How long it waits after a look that failed: the queue or a database did
/// not answer.
const LOOK_AGAIN_AFTER: Duration = Duration::from_secs(5);

/// How long one look may take. The jobs database gets 3 seconds for each of
/// the three questions that a look asks it, and the queue 6 for the job: the
/// rest is for whether the feature is on, which has no limit of its own.
const LOOK_WITHIN: Duration = Duration::from_secs(30);

/// How long the looks at a schedule may go without going round before they
/// count as stuck: a look and the wait after it, and room for the rest.
const SCHEDULE_STALL: Duration = Duration::from_secs(60);

/// Queues a job for each time of each schedule of the modules that are on.
///
/// Each schedule is looked at on its own, so that one whose feature cannot be
/// read holds up no other.
pub struct Scheduler {
    schedules: Vec<Looks>,
    features: Arc<dyn FeatureFlags>,
}

impl Scheduler {
    /// Begins nothing yet: [`run`](Self::run) does. With no schedule, there
    /// is nothing to do.
    pub fn new(modules: &Modules) -> Self {
        let features = modules.features.flags.clone();
        Self::of(
            &modules.schedules,
            &modules.jobs.queue_scheduled_job(features.clone()),
            &modules.queue,
            features,
            &global::meter(env!("CARGO_CRATE_NAME")),
        )
    }

    fn of(
        schedules: &[Schedule],
        step: &QueueScheduledJob,
        queue: &TracedJobs,
        features: Arc<dyn FeatureFlags>,
        meter: &Meter,
    ) -> Self {
        let runs = meter
            .u64_counter("jobs.schedule.runs")
            .with_unit("{run}")
            .with_description(
                "Times of a schedule that came, by the kind of its job and outcome: queued, or \
                 left_out while the job of an earlier time waited, ran or was tried again.",
            )
            .build();
        let looks = |schedule: &Schedule| Looks {
            schedule: *schedule,
            progress: Progress::default(),
            step: step.clone(),
            queue: queue.clone(),
            runs: runs.clone(),
            heartbeat: Heartbeat::new(
                format!("the schedule of {}", schedule.kind()),
                SCHEDULE_STALL,
            ),
        };
        Self {
            schedules: schedules.iter().map(looks).collect(),
            features,
        }
    }

    /// What the looks at each schedule beat: the liveness of `work` reads
    /// them.
    pub fn heartbeats(&self) -> Vec<Heartbeat> {
        let schedules = self.schedules.iter();
        schedules.map(|looks| looks.heartbeat.clone()).collect()
    }

    /// Looks at each schedule every [`LOOK_INTERVAL`] until `shutdown` turns
    /// true. It then stops once the looks in hand have ended, each within
    /// half a minute.
    pub async fn run(self, shutdown: watch::Receiver<bool>) {
        if self.schedules.is_empty() {
            return;
        }
        let declared: Vec<_> = self.schedules.iter().map(|looks| looks.schedule).collect();
        let mut schedules = JoinSet::new();
        for looks in self.schedules {
            // So the jobs that it queues are the deployment's.
            schedules.spawn(for_the_deployment(looks.run(shutdown.clone())));
        }
        // Beside them: it holds up none while the flags cannot be read.
        let mut stop = shutdown;
        tokio::select! {
            () = report(&declared, &*self.features) => {}
            _ = stop.changed() => {}
        }
        let mut crashed = None;
        while let Some(ended) = schedules.join_next().await {
            crashed = ended.err().or(crashed);
        }
        if let Some(panic) = crashed.and_then(|err| err.try_into_panic().ok()) {
            resume_unwind(panic);
        }
        tracing::info!("scheduler stopped");
    }

    /// Looks at each schedule once, and returns the kind of each job that it
    /// queued. For tests, which move the clock: [`run`](Self::run) looks every
    /// second.
    pub async fn look(&mut self) -> Vec<JobKind> {
        let mut queued = Vec::new();
        for looks in &mut self.schedules {
            if let Ok(Looked::Queued) = looks.look().await {
                queued.push(looks.schedule.kind());
            }
        }
        queued
    }
}

/// Logs which of `schedules` run from now on, and which wait until an admin
/// turns their feature on.
async fn report(schedules: &[Schedule], features: &dyn FeatureFlags) {
    let system = Actor::system();
    let (mut on, mut off, mut unknown) = (Vec::new(), Vec::new(), Vec::new());
    for schedule in schedules {
        let runs = format!("{} {}", schedule.kind(), schedule.when());
        let Some(feature) = schedule.feature() else {
            on.push(runs);
            continue;
        };
        let runs = format!("{runs}, by {feature}");
        let asked = features.check(&system, feature);
        match tokio::time::timeout(LOOK_WITHIN, asked).await {
            Ok(Ok(true)) => on.push(runs),
            Ok(Ok(false)) => off.push(runs),
            // Whoever looks next says why.
            Ok(Err(_)) | Err(_) => unknown.push(runs),
        }
    }
    tracing::info!(
        ?on,
        ?off,
        ?unknown,
        "jobs that run on a schedule: those that are off wait until an admin turns on the \
         feature that they are by"
    );
}

/// The looks at one schedule.
struct Looks {
    schedule: Schedule,
    progress: Progress,
    step: QueueScheduledJob,
    queue: TracedJobs,
    runs: Counter<u64>,
    heartbeat: Heartbeat,
}

impl Looks {
    async fn run(mut self, shutdown: watch::Receiver<bool>) {
        let heartbeat = self.heartbeat.clone();
        let _running = heartbeat.running();
        let mut timer = Timer::every(LOOK_INTERVAL, &shutdown);
        while timer.tick().await {
            heartbeat.beat();
            if self.look().await.is_err() {
                timer.wait(LOOK_AGAIN_AFTER);
            }
        }
    }

    /// Looks once, and counts what became of a time that has come. A look that
    /// fails is logged: the next goes on from there.
    async fn look(&mut self) -> Result<Looked, AppError> {
        let kind = self.schedule.kind();
        let queue = &self.queue;
        let look = self.step.execute(self.schedule, &mut self.progress, |job| {
            queue.enqueue_and_tell(job)
        });
        let looked = tokio::time::timeout(LOOK_WITHIN, look)
            .await
            .unwrap_or_else(|_| {
                let message = format!("the look did not end within {LOOK_WITHIN:?}");
                Err(AppError::internal(message))
            });
        match &looked {
            Ok(Looked::Queued) => self.count("queued"),
            Ok(Looked::LeftOut) => self.count("left_out"),
            Ok(Looked::NothingDue | Looked::Off | Looked::Held) => {}
            Err(err) => tracing::error!(
                error = err.source().unwrap_or(err),
                details = ?err,
                job.kind = kind.name(),
                "looking whether a time of a schedule has come failed; it looks again in a few \
                 seconds"
            ),
        }
        looked
    }

    fn count(&self, outcome: &'static str) {
        self.runs.add(
            1,
            &[
                KeyValue::new("job.kind", self.schedule.kind().name()),
                KeyValue::new("outcome", outcome),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use async_trait::async_trait;
    use jobs_application::JobsUseCases;
    use jobs_domain::{JobCatalog, JobQueue as _, Run, Schedules, TimeClaim, Turn};
    use jobs_infrastructure::{
        InMemoryDeadJobRepository, InMemoryJobQueue, InMemorySchedules, InMemoryUniqueKeys,
    };
    use kernel::{
        Clock, Feature, TimeDelta, Timestamp, When,
        testing::{FakeAuthorizer, FakeFeatures},
    };
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use tokio::{task::JoinHandle, time::Instant};
    use uuid::Uuid;

    use super::*;
    use crate::testing::logged;

    const HOLDS: Feature = Feature::new("books:Holds", "Hold books.").all_or_nothing();
    const REMIND: JobKind = JobKind::new("books:Remind");
    const COUNT: JobKind = JobKind::new("books:Count");
    const REMINDS: Schedule = Schedule::always(REMIND, When::every_minutes(15));
    const COUNTS: Schedule = Schedule::always(COUNT, When::every_minutes(15));

    /// The time, as the runtime of the test has it: it starts at 06:31 UTC,
    /// and moves only while every task waits.
    struct RuntimesClock(Instant);

    impl Clock for RuntimesClock {
        fn now(&self) -> Timestamp {
            let passed = TimeDelta::from_std(self.0.elapsed()).unwrap();
            Timestamp::UNIX_EPOCH + TimeDelta::minutes(6 * 60 + 31) + passed
        }
    }

    /// Schedules in memory, which for [`REMIND`] do as the test says.
    #[derive(Default)]
    struct Store {
        does: Mutex<Does>,
        /// How often somebody claimed a time of [`REMIND`].
        claims: AtomicUsize,
        /// Whether [`Does::Block`] still does.
        blocks: AtomicBool,
        schedules: InMemorySchedules,
    }

    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    enum Does {
        #[default]
        Answer,
        Fail,
        /// Never answers.
        Hang,
        Panic,
        /// Holds the thread that asks, until the test says so, or for a
        /// while if that fails.
        Block,
    }

    impl Store {
        fn that(does: Does) -> Arc<Self> {
            Arc::new(Self {
                does: Mutex::new(does),
                blocks: AtomicBool::new(true),
                ..Self::default()
            })
        }

        fn claims(&self) -> usize {
            self.claims.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl Schedules for Store {
        async fn claim(
            &self,
            kind: &str,
            time: Timestamp,
            by: Uuid,
            now: Timestamp,
            hold: TimeDelta,
        ) -> Result<TimeClaim, AppError> {
            if kind == REMIND.name() {
                self.claims.fetch_add(1, Ordering::SeqCst);
                let does = *self.does.lock().unwrap();
                match does {
                    Does::Answer => {}
                    Does::Fail => return Err(AppError::internal("the database is down")),
                    Does::Hang => std::future::pending().await,
                    Does::Panic => panic!("a mistake"),
                    Does::Block => {
                        let asked = std::time::Instant::now();
                        while self.blocks.load(Ordering::SeqCst)
                            && asked.elapsed() < Duration::from_secs(30)
                        {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    }
                }
            }
            self.schedules.claim(kind, time, by, now, hold).await
        }

        async fn note(
            &self,
            kind: &str,
            time: Timestamp,
            by: Uuid,
            queued_at: Option<Timestamp>,
        ) -> Result<(), AppError> {
            self.schedules.note(kind, time, by, queued_at).await
        }

        async fn release(&self, kind: &str, by: Uuid) -> Result<(), AppError> {
            self.schedules.release(kind, by).await
        }

        async fn pass(&self, kind: &str, time: Timestamp) -> Result<(), AppError> {
            self.schedules.pass(kind, time).await
        }

        async fn begin_run(
            &self,
            kind: &str,
            run: Run,
            now: Timestamp,
            hold: TimeDelta,
        ) -> Result<Turn, AppError> {
            self.schedules.begin_run(kind, run, now, hold).await
        }

        async fn end_run(&self, kind: &str, id: Uuid) -> Result<(), AppError> {
            self.schedules.end_run(kind, id).await
        }

        async fn last_queued(&self, kinds: &[&str]) -> Result<Vec<(String, Timestamp)>, AppError> {
            self.schedules.last_queued(kinds).await
        }
    }

    /// A scheduler that goes round, over a queue that nobody takes jobs from
    /// but the test.
    struct Setup {
        queue: InMemoryJobQueue,
        keys: Arc<InMemoryUniqueKeys>,
        clock: Arc<RuntimesClock>,
        metrics: SdkMeterProvider,
        exported: InMemoryMetricExporter,
        heartbeats: Vec<Heartbeat>,
        stop: watch::Sender<bool>,
        running: JoinHandle<()>,
    }

    impl Setup {
        fn of(schedules: &[Schedule], store: &Arc<Store>, features: FakeFeatures) -> Self {
            Self::with(schedules, store, features, SCHEDULE_STALL)
        }

        fn with(
            schedules: &[Schedule],
            store: &Arc<Store>,
            features: FakeFeatures,
            stalls_after: Duration,
        ) -> Self {
            let exported = InMemoryMetricExporter::default();
            let metrics = SdkMeterProvider::builder()
                .with_periodic_exporter(exported.clone())
                .build();
            let clock = Arc::new(RuntimesClock(Instant::now()));
            let (queue, keys) = (InMemoryJobQueue::default(), Arc::default());
            let dead = Arc::new(InMemoryDeadJobRepository::default());
            let jobs = JobsUseCases::new(
                Arc::new(FakeAuthorizer::allow_all()),
                Arc::new(queue.clone()),
                dead.clone(),
                dead,
                Arc::clone(&keys) as _,
                store.clone(),
                JobCatalog::new([REMIND, COUNT]).unwrap(),
                clock.clone(),
                TimeDelta::days(90),
            );
            let features = Arc::new(features);
            let mut scheduler = Scheduler::of(
                schedules,
                &jobs.queue_scheduled_job(features.clone()),
                &TracedJobs::new(&jobs, Duration::from_secs(30)),
                features,
                &metrics.meter("test"),
            );
            for looks in &mut scheduler.schedules {
                looks.heartbeat = Heartbeat::new("a schedule", stalls_after);
            }
            let heartbeats = scheduler.heartbeats();
            let (stop, stopped) = watch::channel(false);
            Self {
                queue,
                keys,
                clock,
                metrics,
                exported,
                heartbeats,
                stop,
                running: tokio::spawn(scheduler.run(stopped)),
            }
        }

        /// Does the jobs that wait, and returns their kinds.
        async fn run_jobs(&self) -> Vec<String> {
            let now = self.clock.now();
            let lease = now + TimeDelta::minutes(1);
            let claimed = self.queue.claim(now, lease, 100).await.unwrap();
            let mut ran = Vec::new();
            for job in claimed {
                self.queue.complete(&job).await.unwrap();
                let held = (
                    job.job().kind(),
                    job.job().unique_key().unwrap(),
                    job.job().id(),
                );
                jobs_domain::UniqueKeys::release(&*self.keys, &[held])
                    .await
                    .unwrap();
                ran.push(job.job().kind().to_owned());
            }
            ran.sort();
            ran
        }

        /// Stops it, and returns what it counted: the attributes of each
        /// point, and its value.
        async fn stop(self) -> Vec<(String, u64)> {
            self.stop.send_replace(true);
            self.running.await.unwrap();
            assert!(self.heartbeats.iter().all(|beats| beats.alive().is_err()));
            self.metrics.force_flush().unwrap();
            let mut counted = Vec::new();
            for resource in self.exported.get_finished_metrics().unwrap() {
                for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                    assert_eq!(metric.name(), "jobs.schedule.runs");
                    assert_eq!(metric.unit(), "{run}");
                    let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                        panic!("not a counter: {metric:?}");
                    };
                    counted.extend(sum.data_points().map(|point| {
                        let mut attributes: Vec<_> = point
                            .attributes()
                            .map(|kv| format!("{}={}", kv.key, kv.value))
                            .collect();
                        attributes.sort();
                        (attributes.join(" "), point.value())
                    }));
                }
            }
            counted.sort();
            counted
        }
    }

    async fn seconds(seconds: u64) {
        tokio::time::sleep(Duration::from_secs(seconds)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn each_time_gets_a_job_within_a_second_and_is_counted_or_left_out_and_counted() {
        let setup = Setup::of(&[REMINDS], &Store::that(Does::Answer), FakeFeatures::off());
        let mut ran = Vec::new();

        // From 06:32 to 07:59, a second past each minute.
        seconds(1).await;
        for minute in 32..=119 {
            seconds(60).await;
            // The job of 07:15 still waits at 07:30.
            if (75..=90).contains(&minute) {
                continue;
            }
            for kind in setup.run_jobs().await {
                ran.push((minute, kind));
            }
        }

        let at = [45, 60, 91, 105];
        assert_eq!(ran, at.map(|minute| (minute, "books:Remind".to_owned())));
        assert!(setup.heartbeats.iter().all(|beats| beats.alive().is_ok()));
        assert_eq!(
            setup.stop().await,
            [
                ("job.kind=books:Remind outcome=left_out".to_owned(), 1),
                ("job.kind=books:Remind outcome=queued".to_owned(), 4),
            ]
        );
    }

    /// The database goes down before 06:45, and comes back at 06:50.
    #[tokio::test(start_paused = true)]
    async fn a_look_that_fails_is_logged_and_tried_again_every_few_seconds_until_it_works() {
        let store = Store::that(Does::Answer);
        let setup = Setup::of(&[REMINDS], &store, FakeFeatures::off());
        seconds(60).await;
        let (log, _subscriber) = logged();

        *store.does.lock().unwrap() = Does::Fail;
        let before = store.claims();
        seconds(18 * 60).await;

        let looked = store.claims() - before;
        assert!((59..=61).contains(&looked), "{looked} in 5 minutes");
        let failed = "ERROR framework::schedules: looking whether a time of a schedule has come \
                      failed; it looks again in a few seconds error=the database is down";
        assert_eq!(log.text().matches(failed).count(), looked, "{}", log.text());
        assert!(log.text().contains("job.kind=\"books:Remind\""));
        assert!(setup.run_jobs().await.is_empty());

        *store.does.lock().unwrap() = Does::Answer;
        seconds(5).await;
        assert_eq!(setup.run_jobs().await, ["books:Remind"]);
        assert_eq!(
            setup.stop().await,
            [("job.kind=books:Remind outcome=queued".to_owned(), 1)]
        );
    }

    /// Each look at the one ends in half a minute, so nothing restarts a
    /// server that a restart would not help.
    #[tokio::test(start_paused = true)]
    async fn a_schedule_that_gets_no_answer_holds_up_no_other_and_is_looked_at_again() {
        let store = Store::that(Does::Hang);
        let setup = Setup::of(&[REMINDS, COUNTS], &store, FakeFeatures::off());

        for _ in 0..14 * 60 {
            seconds(1).await;
            assert!(setup.heartbeats.iter().all(|beats| beats.alive().is_ok()));
        }
        assert_eq!(store.claims(), 14 * 60 / 35);
        seconds(1).await;
        assert_eq!(setup.run_jobs().await, ["books:Count"]);

        *store.does.lock().unwrap() = Does::Answer;
        // It begins with its next time, as one that is new.
        seconds(40).await;
        assert!(setup.run_jobs().await.is_empty());
        seconds(15 * 60).await;
        assert_eq!(setup.run_jobs().await, ["books:Count", "books:Remind"]);
        setup.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_mistake_in_one_loop_ends_no_other_and_is_not_kept_quiet() {
        let store = Store::that(Does::Panic);
        let setup = Setup::of(&[REMINDS, COUNTS], &store, FakeFeatures::off());

        seconds(14 * 60 + 1).await;

        assert_eq!(setup.run_jobs().await, ["books:Count"]);
        let [reminds, counts] = &setup.heartbeats[..] else {
            panic!("one for each");
        };
        assert_eq!(reminds.alive(), Err("a schedule has ended".to_owned()));
        assert_eq!(counts.alive(), Ok(()));
        setup.stop.send_replace(true);
        assert!(setup.running.await.unwrap_err().is_panic());
    }

    /// A thread is held for real here, so the clock is the machine's. The
    /// runtime's timers may stop with that thread, so the test uses none.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_look_that_holds_its_thread_is_seen_to_be_stuck() {
        let store = Store::that(Does::Block);
        let stall = Duration::from_millis(200);
        let setup = Setup::with(&[REMINDS], &store, FakeFeatures::off(), stall);
        let [heartbeat] = &setup.heartbeats[..] else {
            panic!("one for each");
        };
        let comes = |stuck: bool| {
            let asked = std::time::Instant::now();
            while heartbeat.alive().is_err() != stuck {
                assert!(asked.elapsed() < Duration::from_secs(10), "{stuck}");
                std::thread::sleep(Duration::from_millis(1));
            }
        };

        comes(true);
        let problem = heartbeat.alive().unwrap_err();
        assert!(
            problem.starts_with("a schedule has not gone round in "),
            "{problem}"
        );

        store.blocks.store(false, Ordering::SeqCst);
        comes(false);
        setup.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_log_of_a_start_names_the_schedules_that_run_and_those_that_are_off() {
        const HELD: Schedule = Schedule::behind(HOLDS, COUNT, When::daily_at(6, 30));
        let started = async |features| {
            let (log, _subscriber) = logged();
            let store = Store::that(Does::Answer);
            let setup = Setup::of(&[REMINDS, HELD], &store, features);
            seconds(1).await;
            setup.stop().await;
            log.text()
        };
        let message = "jobs that run on a schedule: those that are off wait until an admin turns \
                       on the feature that they are by";
        let reminds = "books:Remind every 15 minutes";
        let counts = "books:Count each day at 06:30 UTC, by books:Holds";

        for (features, says) in [
            (
                FakeFeatures::on(&[HOLDS]),
                format!("on=[{reminds:?}, {counts:?}] off=[] unknown=[]"),
            ),
            (
                FakeFeatures::off(),
                format!("on=[{reminds:?}] off=[{counts:?}] unknown=[]"),
            ),
            (
                FakeFeatures::unreadable(),
                format!("on=[{reminds:?}] off=[] unknown=[{counts:?}]"),
            ),
        ] {
            let log = started(features).await;
            let line = format!("INFO framework::schedules: {message} {says}");
            assert_eq!(log.matches(&line).count(), 1, "{log}");
        }
    }

    #[tokio::test]
    async fn with_no_schedule_there_is_nothing_to_run_and_nobody_is_asked() {
        let (log, _subscriber) = logged();
        let store = Store::that(Does::Panic);

        let setup = Setup::of(&[], &store, FakeFeatures::unreadable());

        assert!(setup.heartbeats.is_empty());
        setup.running.await.unwrap();
        assert_eq!(log.text(), "", "it stops before anyone asks it to");
    }
}
