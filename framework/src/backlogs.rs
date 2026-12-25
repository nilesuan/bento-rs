//! The gauges of what waits: how many jobs wait for a worker, and for how
//! long the one due the longest has; how many dead jobs are kept, for an
//! admin; and how many emails wait to be sent, and for how long the one
//! queued first has. Each is read as the metrics are exported, and only
//! then (ADR 0112).
//!
//! OpenTelemetry asks one gauge after the other for its value, on a thread
//! of its own, and exports no metric before each has answered, however long
//! that takes. So the async runtime does the reading, which that thread
//! waits for only so long, and one reading serves them all.

use std::{
    error::Error as _,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    time::Duration,
};

use jobs_application::{CountDeadJobs, MeasureBacklog};
use kernel::{AppError, TimeDelta};
use notifications_application::MeasureOutbox;
use opentelemetry::{global, metrics::Meter};
use tokio::runtime::Handle;

use crate::Modules;

/// How long each store has to answer. A little longer than the 5 seconds
/// that a read of Postgres waits for a database connection, whose own error
/// then says what is wrong.
const PATIENCE: Duration = Duration::from_secs(6);

/// Reports the gauges from now on, each time the metrics are exported. Call
/// it once, in the runtime that is to do the reading.
///
/// Every process that runs or queues jobs reports the same numbers, those of
/// the whole queue and the whole outbox: one that only queues them sees them
/// grow while no worker runs.
pub fn report_backlogs(modules: &Modules) {
    let stores = Stores {
        queue: modules.jobs.measure_backlog.clone(),
        dead: modules.jobs.count_dead_jobs.clone(),
        outbox: modules.notifications.measure_outbox.clone(),
    };
    let readings = Arc::new(Readings::new(stores, PATIENCE));
    report_to(&global::meter(env!("CARGO_PKG_NAME")), &readings);
}

fn report_to(meter: &Meter, readings: &Arc<Readings>) {
    let next_for = |gauge| {
        let readings = readings.clone();
        move || readings.next(gauge)
    };

    let reading = next_for(Gauge::Due);
    meter
        .u64_observable_gauge("jobs.due.count")
        .with_unit("{job}")
        .with_description("Jobs that are due and wait for a worker.")
        .with_callback(move |gauge| {
            if let Some(queue) = reading().queue {
                gauge.observe(queue.due, &[]);
            }
        })
        .build();
    let reading = next_for(Gauge::DueLongestWait);
    meter
        .f64_observable_gauge("jobs.due.longest_wait")
        .with_unit("s")
        .with_description("How long the job due the longest has waited for a worker.")
        .with_callback(move |gauge| {
            if let Some(wait) = reading().queue.and_then(|queue| queue.longest_wait) {
                gauge.observe(seconds(wait), &[]);
            }
        })
        .build();
    let reading = next_for(Gauge::Dead);
    meter
        .u64_observable_gauge("jobs.dead.count")
        .with_unit("{job}")
        .with_description("Dead jobs that are kept, until an admin deals with each or it expires.")
        .with_callback(move |gauge| {
            if let Some(dead) = reading().dead {
                gauge.observe(dead, &[]);
            }
        })
        .build();
    let reading = next_for(Gauge::Pending);
    meter
        .u64_observable_gauge("notifications.pending.count")
        .with_unit("{email}")
        .with_description("Emails in the outbox that are neither sent nor given up on.")
        .with_callback(move |gauge| {
            if let Some(outbox) = reading().outbox {
                gauge.observe(outbox.pending, &[]);
            }
        })
        .build();
    let reading = next_for(Gauge::PendingLongestWait);
    meter
        .f64_observable_gauge("notifications.pending.longest_wait")
        .with_unit("s")
        .with_description("How long the pending email that was queued first has waited.")
        .with_callback(move |gauge| {
            if let Some(outbox) = reading().outbox {
                gauge.observe(seconds(outbox.longest_wait), &[]);
            }
        })
        .build();
}

/// `wait`, as a gauge says it. A clock behind another's sees none.
fn seconds(wait: TimeDelta) -> f64 {
    wait.to_std().unwrap_or_default().as_secs_f64()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gauge {
    Due,
    DueLongestWait,
    Dead,
    Pending,
    PendingLongestWait,
}

/// What counts, in each store.
#[derive(Clone)]
struct Stores {
    queue: MeasureBacklog,
    dead: CountDeadJobs,
    outbox: MeasureOutbox,
}

/// What a reading found. What failed or took too long is missing, and the
/// gauges that report it then export nothing, rather than an old number.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Reading {
    queue: Option<jobs_domain::Backlog>,
    dead: Option<u64>,
    outbox: Option<notifications_domain::Backlog>,
}

/// Takes the readings, one for all the gauges of an export.
struct Readings {
    stores: Stores,
    patience: Duration,
    runtime: Handle,
    /// The last reading, with the gauges that have reported it.
    last: Mutex<Option<(Reading, Vec<Gauge>)>>,
}

impl Readings {
    /// Reads `stores` in the current runtime, and gives each `patience` to
    /// answer.
    fn new(stores: Stores, patience: Duration) -> Self {
        Self {
            stores,
            patience,
            runtime: Handle::current(),
            last: Mutex::default(),
        }
    }

    /// What `gauge` reports next. An export asks each gauge once, so one
    /// that has reported the last reading is asked for the next export, and
    /// takes a new one, which the others then report too.
    fn next(&self, gauge: Gauge) -> Reading {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let (reading, mut reported) = match last.take() {
            Some((reading, reported)) if !reported.contains(&gauge) => (reading, reported),
            _ => (self.take(), Vec::new()),
        };
        reported.push(gauge);
        *last = Some((reading, reported));
        reading
    }

    /// Reads every store in the runtime, and waits here for the answer. A
    /// process that stops exports its metrics a last time once its runtime
    /// has ended, which drops the task, and `answer` with it: nothing is
    /// found.
    fn take(&self) -> Reading {
        let (stores, patience) = (self.stores.clone(), self.patience);
        let (answer, answered) = mpsc::channel();
        self.runtime.spawn(async move {
            // Fails only once the thread has stopped waiting.
            let _ = answer.send(stores.read(patience).await);
        });
        // A moment more than the task takes, should the runtime be busy.
        match answered.recv_timeout(patience + Duration::from_secs(1)) {
            Ok(reading) => reading,
            Err(RecvTimeoutError::Timeout) => {
                // To stdout alone: see `Stores::read`.
                tracing::warn!("counting what waits failed: this process is too busy to do it");
                Reading::default()
            }
            Err(RecvTimeoutError::Disconnected) => Reading::default(),
        }
    }
}

impl Stores {
    /// Asks every store at once, each for `patience` at most. What fails is
    /// logged here, in the runtime: OpenTelemetry keeps what its own thread
    /// logs out of the logs that it exports.
    async fn read(&self, patience: Duration) -> Reading {
        let (queue, dead, outbox) = tokio::join!(
            within(patience, self.queue.execute()),
            within(patience, self.dead.execute()),
            within(patience, self.outbox.execute()),
        );
        let queue = queue.inspect_err(|err| {
            tracing::warn!(
                error = err.source().unwrap_or(err),
                details = ?err,
                "counting the jobs that wait failed"
            );
        });
        let dead = dead.inspect_err(|err| {
            tracing::warn!(
                error = err.source().unwrap_or(err),
                details = ?err,
                "counting the dead jobs failed"
            );
        });
        let outbox = outbox.inspect_err(|err| {
            tracing::warn!(
                error = err.source().unwrap_or(err),
                details = ?err,
                "counting the emails that wait failed"
            );
        });
        Reading {
            queue: queue.ok(),
            dead: dead.ok(),
            outbox: outbox.ok(),
        }
    }
}

/// What `reading` answers, which fails if it takes longer than `patience`.
async fn within<T>(
    patience: Duration,
    reading: impl Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::time::timeout(patience, reading)
        .await
        .unwrap_or_else(|_| Err(AppError::internal(format!("no answer within {patience:?}"))))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use async_trait::async_trait;
    use jobs_domain::{ClaimedJob, DeadJob, DeadJobRepository, JobId, JobQueue, QueuedJob};
    use kernel::{Change, Page, PageRequest, SystemClock, Timestamp, testing::TracedErrors};
    use notifications_domain::{
        Claim, DeliveryHold, Notification, NotificationId, NotificationRepository,
    };
    use opentelemetry::metrics::{Counter, MeterProvider as _};
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use tracing_subscriber::{filter::LevelFilter, fmt, layer::SubscriberExt};
    use uuid::Uuid;

    use super::*;
    use crate::testing::Log;

    /// What a [`Store`] does when it is asked how much it holds.
    #[derive(Clone, Copy)]
    enum Does {
        Answer(u64),
        Fail,
        Hang,
    }

    /// A queue, a store of dead jobs or an outbox, that does as the test
    /// says.
    struct Store {
        does: Mutex<Does>,
        /// For how long the first of what it holds has waited, if it can say.
        waits: Option<TimeDelta>,
        asked: AtomicUsize,
    }

    impl Store {
        fn holding(count: u64) -> Self {
            Self {
                does: Mutex::new(Does::Answer(count)),
                waits: None,
                asked: AtomicUsize::new(0),
            }
        }

        fn waiting(self, milliseconds: i64) -> Self {
            Self {
                waits: Some(TimeDelta::milliseconds(milliseconds)),
                ..self
            }
        }

        fn does(&self, does: Does) {
            *self.does.lock().unwrap() = does;
        }

        async fn count(&self) -> Result<u64, AppError> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let does = *self.does.lock().unwrap();
            match does {
                Does::Answer(count) => Ok(count),
                Does::Fail => Err(AppError::internal("the store is down")),
                Does::Hang => std::future::pending().await,
            }
        }
    }

    #[async_trait]
    impl JobQueue for Store {
        async fn backlog(&self, _: Timestamp) -> Result<jobs_domain::Backlog, AppError> {
            Ok(jobs_domain::Backlog {
                due: self.count().await?,
                longest_wait: self.waits,
            })
        }

        async fn push(&self, _: &QueuedJob) -> Result<bool, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn claim(
            &self,
            _: Timestamp,
            _: Timestamp,
            _: u32,
        ) -> Result<Vec<ClaimedJob>, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn complete(&self, _: &ClaimedJob) -> Result<bool, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn retry(&self, _: &ClaimedJob, _: Timestamp, _: &str) -> Result<(), AppError> {
            unreachable!("a gauge only counts")
        }

        async fn pass_over(
            &self,
            _: &ClaimedJob,
            _: Timestamp,
            _: Option<Timestamp>,
        ) -> Result<(), AppError> {
            unreachable!("a gauge only counts")
        }
    }

    #[async_trait]
    impl DeadJobRepository for Store {
        async fn count(&self) -> Result<u64, AppError> {
            self.count().await
        }

        async fn insert(&self, _: &DeadJob) -> Result<(), AppError> {
            unreachable!("a gauge only counts")
        }

        async fn find(&self, _: JobId) -> Result<Option<DeadJob>, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn list(&self, _: Option<&str>, _: PageRequest) -> Result<Page<DeadJob>, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn delete(&self, _: JobId, _: &Change) -> Result<(), AppError> {
            unreachable!("a gauge only counts")
        }

        async fn forget(&self, _: &DeadJob) -> Result<bool, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn forget_retried(&self, _: &DeadJob, _: &Change) -> Result<bool, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn delete_died_before(
            &self,
            _: Timestamp,
            _: &[&str],
            _: u32,
        ) -> Result<u64, AppError> {
            unreachable!("a gauge only counts")
        }
    }

    #[async_trait]
    impl NotificationRepository for Store {
        async fn backlog(&self, _: Timestamp) -> Result<notifications_domain::Backlog, AppError> {
            Ok(notifications_domain::Backlog {
                pending: self.count().await?,
                longest_wait: self.waits.unwrap(),
            })
        }

        async fn insert(&self, _: &Notification) -> Result<(), AppError> {
            unreachable!("a gauge only counts")
        }

        async fn claim(
            &self,
            _: NotificationId,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<Claim, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn take_overdue(
            &self,
            _: Timestamp,
            _: Timestamp,
            _: u32,
        ) -> Result<Vec<NotificationId>, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn give_back_overdue(
            &self,
            _: &[NotificationId],
            _: Timestamp,
        ) -> Result<(), AppError> {
            unreachable!("a gauge only counts")
        }

        async fn update(
            &self,
            _: &Notification,
            _: Timestamp,
            _: Timestamp,
        ) -> Result<bool, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn hold_claimed(
            &self,
            _: NotificationId,
            _: Timestamp,
            _: Timestamp,
            _: TimeDelta,
        ) -> Result<Option<DeliveryHold>, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn delete_addressed_to(
            &self,
            _: Uuid,
            _: &str,
            _: Timestamp,
        ) -> Result<u64, AppError> {
            unreachable!("a gauge only counts")
        }

        async fn delete_settled(&self, _: Timestamp, _: u32) -> Result<u64, AppError> {
            unreachable!("a gauge only counts")
        }
    }

    /// The gauges, on metrics of the test's own that go out when it says so,
    /// with another metric beside them. At first, 3 jobs wait, the first of
    /// them for 90.5 seconds, 2 are dead, and 4 emails wait, the first for
    /// 7 seconds.
    struct Setup {
        queue: Arc<Store>,
        dead: Arc<Store>,
        outbox: Arc<Store>,
        readings: Arc<Readings>,
        requests: Counter<u64>,
        metrics: SdkMeterProvider,
        exported: InMemoryMetricExporter,
    }

    impl Setup {
        /// Reports in the current runtime.
        fn new(patience: Duration) -> Self {
            Self::with_queue(Store::holding(3).waiting(90_500), patience)
        }

        fn with_queue(queue: Store, patience: Duration) -> Self {
            let exported = InMemoryMetricExporter::default();
            let metrics = SdkMeterProvider::builder()
                .with_periodic_exporter(exported.clone())
                .build();
            let meter = metrics.meter("test");
            let (queue, dead) = (Arc::new(queue), Arc::new(Store::holding(2)));
            let outbox = Arc::new(Store::holding(4).waiting(7_000));
            let clock = Arc::new(SystemClock);
            let stores = Stores {
                queue: MeasureBacklog::new(queue.clone(), clock.clone()),
                dead: CountDeadJobs::new(dead.clone()),
                outbox: MeasureOutbox::new(outbox.clone(), clock),
            };
            let readings = Arc::new(Readings::new(stores, patience));
            report_to(&meter, &readings);
            Self {
                queue,
                dead,
                outbox,
                readings,
                requests: meter.u64_counter("requests").build(),
                metrics,
                exported,
            }
        }

        /// Exports the metrics while the runtime runs, and returns the value
        /// of each, by its name and unit.
        async fn export(&self) -> BTreeMap<String, f64> {
            let metrics = self.metrics.clone();
            self.exported.reset();
            tokio::task::spawn_blocking(move || metrics.force_flush())
                .await
                .unwrap()
                .unwrap();
            self.exported()
        }

        fn exported(&self) -> BTreeMap<String, f64> {
            let mut values = BTreeMap::new();
            for resource in self.exported.get_finished_metrics().unwrap() {
                for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                    let points: Vec<_> = match metric.data() {
                        AggregatedMetrics::U64(MetricData::Gauge(gauge)) => gauge
                            .data_points()
                            .map(|point| (point.attributes().count(), point.value() as f64))
                            .collect(),
                        AggregatedMetrics::F64(MetricData::Gauge(gauge)) => gauge
                            .data_points()
                            .map(|point| (point.attributes().count(), point.value()))
                            .collect(),
                        AggregatedMetrics::U64(MetricData::Sum(sum)) => sum
                            .data_points()
                            .map(|point| (point.attributes().count(), point.value() as f64))
                            .collect(),
                        data => panic!("neither a gauge nor a counter: {data:?}"),
                    };
                    let [(0, value)] = points[..] else {
                        panic!("one point, without attributes: {metric:?}");
                    };
                    values.insert(format!("{} {}", metric.name(), metric.unit()), value);
                }
            }
            values
        }
    }

    fn values<const N: usize>(values: [(&str, f64); N]) -> BTreeMap<String, f64> {
        values
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect()
    }

    /// Keeps what this thread logs until the guard drops.
    fn logged() -> (Log, tracing::subscriber::DefaultGuard) {
        // The test binary's own subscriber first. While tracing knows of one
        // only, it asks that one alone whether to log an event that a thread
        // reaches first, and keeps the answer, which a test beside this one
        // could make a no.
        drop(TracedErrors::start());
        let log = Log::default();
        let lines = log.clone();
        let layer = fmt::layer()
            .with_ansi(false)
            .with_writer(move || lines.clone());
        let subscriber = tracing_subscriber::registry()
            .with(LevelFilter::INFO)
            .with(layer);
        (log, tracing::subscriber::set_default(subscriber))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_export_reads_every_store_once_and_says_what_it_answers() {
        let setup = Setup::new(PATIENCE);

        assert_eq!(
            setup.export().await,
            values([
                ("jobs.dead.count {job}", 2.0),
                ("jobs.due.count {job}", 3.0),
                ("jobs.due.longest_wait s", 90.5),
                ("notifications.pending.count {email}", 4.0),
                ("notifications.pending.longest_wait s", 7.0),
            ])
        );
        setup.queue.does(Does::Answer(5));
        setup.dead.does(Does::Answer(0));
        setup.outbox.does(Does::Answer(1));
        assert_eq!(
            setup.export().await,
            values([
                ("jobs.dead.count {job}", 0.0),
                ("jobs.due.count {job}", 5.0),
                ("jobs.due.longest_wait s", 90.5),
                ("notifications.pending.count {email}", 1.0),
                ("notifications.pending.longest_wait s", 7.0),
            ])
        );
        for store in [setup.queue, setup.dead, setup.outbox] {
            assert_eq!(store.asked.load(Ordering::SeqCst), 2, "once an export");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_queue_that_cannot_say_how_long_its_jobs_have_waited_reports_their_number() {
        let setup = Setup::with_queue(Store::holding(3), PATIENCE);

        let exported = setup.export().await;

        assert_eq!(exported.get("jobs.due.count {job}"), Some(&3.0));
        assert!(!exported.contains_key("jobs.due.longest_wait s"));
        assert_eq!(exported.len(), 4, "{exported:?}");
    }

    /// An export never repeats an old number for a store that has stopped
    /// answering, and never waits for it for long: everything else that the
    /// process measures waits with it.
    #[tokio::test]
    async fn what_a_store_does_not_answer_is_left_out_and_logged_until_it_does() {
        for (does, error) in [
            (Does::Fail, "the store is down"),
            (Does::Hang, "no answer within 50ms"),
        ] {
            let (log, _subscriber) = logged();
            let setup = Setup::new(Duration::from_millis(50));
            setup.requests.add(1, &[]);
            let all = setup.export().await;
            assert_eq!(all.len(), 6);
            assert_eq!(log.text(), "", "nothing is wrong");

            for (store, holds, gauges, message) in [
                (
                    &setup.queue,
                    3,
                    "jobs.due.",
                    "counting the jobs that wait failed",
                ),
                (
                    &setup.dead,
                    2,
                    "jobs.dead.",
                    "counting the dead jobs failed",
                ),
                (
                    &setup.outbox,
                    4,
                    "notifications.pending.",
                    "counting the emails that wait failed",
                ),
            ] {
                store.does(does);
                let mut others = all.clone();
                others.retain(|name, _| !name.starts_with(gauges));
                assert!(others.len() < all.len());
                assert_eq!(setup.export().await, others);
                let line =
                    format!("WARN framework::backlogs: {message} error={error} details=AppError");
                assert_eq!(log.text().matches(&line).count(), 1, "{}", log.text());

                store.does(Does::Answer(holds));
                assert_eq!(setup.export().await, all, "it answers again");
            }
            assert_eq!(log.text().matches("WARN").count(), 3, "{}", log.text());
            // Its last export needs this thread, which runs what it reads.
            tokio::task::spawn_blocking(|| drop(setup)).await.unwrap();
        }
    }

    /// Else one task that never yields would end every metric that the
    /// process exports, and with them the only sign of it.
    #[tokio::test]
    async fn an_export_does_not_wait_for_long_for_a_runtime_that_is_stuck() {
        let setup = Setup::new(Duration::ZERO);
        setup.requests.add(1, &[]);

        // Holds the only thread that could read the stores.
        setup.metrics.force_flush().unwrap();

        assert_eq!(setup.exported(), values([("requests ", 1.0)]));
        // As that export did, on a thread whose log this test reads.
        let (log, _subscriber) = logged();
        assert_eq!(setup.readings.take(), Reading::default());
        let line = "WARN framework::backlogs: counting what waits failed: this process is too busy";
        assert_eq!(log.text().matches(line).count(), 1, "{}", log.text());
        tokio::task::spawn_blocking(|| drop(setup)).await.unwrap();
    }

    /// The metrics go out a last time after the runtime has stopped, and an
    /// export may be waiting for a store as it does.
    #[test]
    fn a_process_that_stops_exports_its_other_metrics_without_waiting_for_a_store() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let hour = Duration::from_secs(60 * 60);
        let setup = runtime.block_on(async { Setup::new(hour) });
        setup.queue.does(Does::Hang);
        setup.requests.add(1, &[]);
        let metrics = setup.metrics.clone();
        let exporting = std::thread::spawn(move || metrics.force_flush());
        while setup.queue.asked.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }

        drop(runtime);
        exporting.join().unwrap().unwrap();
        assert_eq!(setup.exported(), values([("requests ", 1.0)]));

        setup.exported.reset();
        setup.requests.add(1, &[]);
        setup.metrics.shutdown().unwrap();
        assert_eq!(setup.exported().keys().collect::<Vec<_>>(), ["requests "]);
        assert_eq!(setup.queue.asked.load(Ordering::SeqCst), 1);
    }
}
