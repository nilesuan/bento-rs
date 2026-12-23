//! The gauges of background jobs: how many wait for a worker, for how long
//! the one due the longest has waited, and how many dead jobs are kept.
//! Each is read as the metrics are exported, and only then (ADR 0112).
//!
//! OpenTelemetry asks one gauge after the other for its value, on a thread
//! of its own, and exports no metric before each has answered, however long
//! that takes. So the async runtime does the reading, which that thread
//! waits for only so long, and one reading serves all three.

use std::{
    error::Error as _,
    sync::{Arc, Mutex, PoisonError, mpsc},
    time::Duration,
};

use jobs_application::{CountDeadJobs, JobsUseCases, MeasureBacklog};
use jobs_domain::Backlog;
use kernel::AppError;
use opentelemetry::{global, metrics::Meter};
use tokio::runtime::Handle;

/// How long the queue and the store of dead jobs have to answer. A little
/// longer than the 5 seconds that a read of Postgres waits for a database
/// connection, whose own error then says what is wrong.
const PATIENCE: Duration = Duration::from_secs(6);

/// Reports the gauges from now on, each time the metrics are exported. Call
/// it once, in the runtime that is to do the reading.
///
/// Every process that runs or queues jobs reports the same numbers, those of
/// the whole queue: one that only queues them sees the backlog grow while no
/// worker runs.
pub fn report_jobs(jobs: &JobsUseCases) {
    let meter = global::meter(env!("CARGO_PKG_NAME"));
    let (measure_backlog, count_dead_jobs) =
        (jobs.measure_backlog.clone(), jobs.count_dead_jobs.clone());
    report_to(&meter, measure_backlog, count_dead_jobs, PATIENCE);
}

fn report_to(
    meter: &Meter,
    measure_backlog: MeasureBacklog,
    count_dead_jobs: CountDeadJobs,
    patience: Duration,
) {
    let readings = Arc::new(Readings {
        measure_backlog,
        count_dead_jobs,
        patience,
        runtime: Handle::current(),
        last: Mutex::default(),
    });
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
            if let Some(backlog) = reading().backlog {
                gauge.observe(backlog.due, &[]);
            }
        })
        .build();
    let reading = next_for(Gauge::LongestWait);
    meter
        .f64_observable_gauge("jobs.due.longest_wait")
        .with_unit("s")
        .with_description("How long the job due the longest has waited for a worker.")
        .with_callback(move |gauge| {
            if let Some(wait) = reading().backlog.and_then(|backlog| backlog.longest_wait) {
                gauge.observe(wait.to_std().unwrap_or_default().as_secs_f64(), &[]);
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gauge {
    Due,
    LongestWait,
    Dead,
}

/// What a reading found. What failed or took too long is missing, and the
/// gauges that report it then export nothing, rather than an old number.
#[derive(Debug, Clone, Copy, Default)]
struct Reading {
    backlog: Option<Backlog>,
    dead: Option<u64>,
}

/// Takes the readings, one for all the gauges of an export.
struct Readings {
    measure_backlog: MeasureBacklog,
    count_dead_jobs: CountDeadJobs,
    patience: Duration,
    runtime: Handle,
    /// The last reading, with the gauges that have reported it.
    last: Mutex<Option<(Reading, Vec<Gauge>)>>,
}

impl Readings {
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

    /// Reads both in the runtime, and waits here for the answer. A process
    /// that stops exports its metrics a last time once its runtime has
    /// ended, which drops the task, and `answer` with it: nothing is found.
    fn take(&self) -> Reading {
        let (measure_backlog, count_dead_jobs) =
            (self.measure_backlog.clone(), self.count_dead_jobs.clone());
        let patience = self.patience;
        let (answer, answered) = mpsc::channel();
        self.runtime.spawn(async move {
            let (backlog, dead) = tokio::join!(
                within(patience, measure_backlog.execute()),
                within(patience, count_dead_jobs.execute()),
            );
            // Logged here: OpenTelemetry keeps what its own thread logs out
            // of the logs that it exports.
            let backlog = backlog.inspect_err(|err| {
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
            // Fails only once the thread has stopped waiting.
            let _ = answer.send(Reading {
                backlog: backlog.ok(),
                dead: dead.ok(),
            });
        });
        // A moment more than the task takes, should the runtime be busy.
        answered
            .recv_timeout(patience + Duration::from_secs(1))
            .unwrap_or_default()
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
    use kernel::{
        Change, Page, PageRequest, SystemClock, TimeDelta, Timestamp, testing::TracedErrors,
    };
    use opentelemetry::metrics::{Counter, MeterProvider as _};
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };
    use tracing_subscriber::{filter::LevelFilter, fmt, layer::SubscriberExt};

    use super::*;
    use crate::testing::Log;

    /// What a [`Store`] does when it is asked how many jobs it holds.
    #[derive(Clone, Copy)]
    enum Does {
        Answer(u64),
        Fail,
        Hang,
    }

    /// A queue, or a store of dead jobs, that does as the test says.
    struct Store {
        does: Mutex<Does>,
        /// How long its oldest job has waited, if it can say.
        waits: Option<TimeDelta>,
        asked: AtomicUsize,
    }

    impl Store {
        fn holding(jobs: u64) -> Self {
            Self {
                does: Mutex::new(Does::Answer(jobs)),
                waits: Some(TimeDelta::milliseconds(90_500)),
                asked: AtomicUsize::new(0),
            }
        }

        fn does(&self, does: Does) {
            *self.does.lock().unwrap() = does;
        }

        async fn jobs(&self) -> Result<u64, AppError> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            let does = *self.does.lock().unwrap();
            match does {
                Does::Answer(jobs) => Ok(jobs),
                Does::Fail => Err(AppError::internal("the store is down")),
                Does::Hang => std::future::pending().await,
            }
        }
    }

    #[async_trait]
    impl JobQueue for Store {
        async fn backlog(&self, _: Timestamp) -> Result<Backlog, AppError> {
            Ok(Backlog {
                due: self.jobs().await?,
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
            self.jobs().await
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

    /// The gauges, on metrics of the test's own that go out when it says so,
    /// with another metric beside them.
    struct Setup {
        queue: Arc<Store>,
        dead: Arc<Store>,
        requests: Counter<u64>,
        metrics: SdkMeterProvider,
        exported: InMemoryMetricExporter,
    }

    impl Setup {
        /// Reports in the current runtime.
        fn new(queue: Store, dead: Store, patience: Duration) -> Self {
            let exported = InMemoryMetricExporter::default();
            let metrics = SdkMeterProvider::builder()
                .with_periodic_exporter(exported.clone())
                .build();
            let meter = metrics.meter("test");
            let (queue, dead) = (Arc::new(queue), Arc::new(dead));
            report_to(
                &meter,
                MeasureBacklog::new(queue.clone(), Arc::new(SystemClock)),
                CountDeadJobs::new(dead.clone()),
                patience,
            );
            Self {
                queue,
                dead,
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
    async fn each_export_reads_both_stores_once_and_says_what_they_answer() {
        let setup = Setup::new(Store::holding(3), Store::holding(2), PATIENCE);

        assert_eq!(
            setup.export().await,
            values([
                ("jobs.dead.count {job}", 2.0),
                ("jobs.due.count {job}", 3.0),
                ("jobs.due.longest_wait s", 90.5),
            ])
        );
        setup.queue.does(Does::Answer(5));
        setup.dead.does(Does::Answer(0));
        assert_eq!(
            setup.export().await,
            values([
                ("jobs.dead.count {job}", 0.0),
                ("jobs.due.count {job}", 5.0),
                ("jobs.due.longest_wait s", 90.5),
            ])
        );
        for store in [setup.queue, setup.dead] {
            assert_eq!(store.asked.load(Ordering::SeqCst), 2, "once an export");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_queue_that_cannot_say_how_long_its_jobs_have_waited_reports_their_number() {
        let queue = Store {
            waits: None,
            ..Store::holding(3)
        };
        let setup = Setup::new(queue, Store::holding(2), PATIENCE);

        assert_eq!(
            setup.export().await,
            values([
                ("jobs.dead.count {job}", 2.0),
                ("jobs.due.count {job}", 3.0),
            ])
        );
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
            let patience = Duration::from_millis(50);
            let setup = Setup::new(Store::holding(3), Store::holding(2), patience);
            assert_eq!(setup.export().await.len(), 3);
            assert_eq!(log.text(), "", "nothing is wrong");

            setup.queue.does(does);
            setup.requests.add(1, &[]);
            assert_eq!(
                setup.export().await,
                values([("jobs.dead.count {job}", 2.0), ("requests ", 1.0)])
            );
            let line = format!(
                "WARN server::job_gauges: counting the jobs that wait failed error={error} \
                 details=AppError"
            );
            assert!(log.text().contains(&line), "{}", log.text());

            setup.queue.does(Does::Answer(3));
            setup.dead.does(does);
            let exported = setup.export().await;
            assert_eq!(
                exported.keys().collect::<Vec<_>>(),
                [
                    "jobs.due.count {job}",
                    "jobs.due.longest_wait s",
                    "requests "
                ]
            );
            let line = format!(
                "WARN server::job_gauges: counting the dead jobs failed error={error} \
                 details=AppError"
            );
            assert!(log.text().contains(&line), "{}", log.text());

            setup.dead.does(Does::Answer(2));
            assert_eq!(setup.export().await.len(), 4, "both answer again");
            assert_eq!(log.text().matches("WARN").count(), 2, "{}", log.text());
            // Its last export needs this thread, which runs what it reads.
            tokio::task::spawn_blocking(|| drop(setup)).await.unwrap();
        }
    }

    /// Else one task that never yields would end every metric that the
    /// process exports, and with them the only sign of it.
    #[tokio::test]
    async fn an_export_does_not_wait_for_long_for_a_runtime_that_is_stuck() {
        let setup = Setup::new(Store::holding(3), Store::holding(2), Duration::ZERO);
        setup.requests.add(1, &[]);

        // Holds the only thread that could read the stores.
        setup.metrics.force_flush().unwrap();

        assert_eq!(setup.exported(), values([("requests ", 1.0)]));
        tokio::task::spawn_blocking(|| drop(setup)).await.unwrap();
    }

    /// The metrics go out a last time after the runtime has stopped, and an
    /// export may be waiting for a store as it does.
    #[test]
    fn a_process_that_stops_exports_its_other_metrics_without_waiting_for_a_store() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let hour = Duration::from_secs(60 * 60);
        let setup =
            runtime.block_on(async { Setup::new(Store::holding(3), Store::holding(2), hour) });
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
