//! Background jobs: [`TracedJobs`], the `kernel::Jobs` that every module
//! queues through, and the [`Worker`] that runs what they queue.
//!
//! A module declares its kinds of job (`domain/src/jobs.rs`) and the
//! handler of each (`<Module>UseCases::job_handlers`), and `modules.rs`
//! collects both. The worker claims due jobs from the jobs module, runs
//! each in a task of its own with the handler and the timeout of its kind,
//! and gives each outcome back to the jobs module, which decides whether
//! the job is done, tried again later or dead.

use std::{
    collections::BTreeMap,
    error::Error as _,
    num::NonZeroU32,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::bail;
use async_trait::async_trait;
use jobs_application::{Claim, ClaimJobs, EnqueueJob, FinishJob, JobsUseCases, Outcome};
use jobs_domain::{JobCatalog, QUEUING_HOLD};
use kernel::{AppError, Job, JobHandler, JobKind, Jobs, NewJob};
use opentelemetry::{
    KeyValue, global,
    metrics::{Histogram, Meter},
};
use platform::telemetry;
use tokio::{sync::watch, task::JoinSet, time::MissedTickBehavior};
use tracing::{Instrument, Span, field::Empty};
use uuid::Uuid;

use crate::Heartbeat;

/// How often an idle worker looks for due jobs.
pub const JOB_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// How long the job worker may go without going round before it counts as
/// stuck. A round waits for a claim, then at most one [`JOB_POLL_INTERVAL`].
/// It makes a later claim, after ones that found nothing to run, only in its
/// first 3 seconds. A claim on Postgres waits at most 5 seconds for a
/// database connection; one on SQS or RabbitMQ takes no more jobs after 45
/// seconds, retries included, and returns those it took, or fails. Keeping
/// the unique keys of the jobs it took, and releasing those of the jobs that
/// died, add at most 3 seconds each. A minute leaves room for the rest, such
/// as keeping a job that died.
pub const JOB_STALL: Duration = Duration::from_secs(60);

/// The `kernel::Jobs` that `server` gives every module: queues each job
/// with the trace that queues it, so that each of its tries links to it.
///
/// Once started, queuing a job unique by a key goes on to its end, even
/// after its caller is dropped, as a request is when its client goes away
/// or it runs out of time.
#[derive(Clone)]
pub struct TracedJobs {
    enqueue: EnqueueJob,
}

impl TracedJobs {
    pub fn new(enqueue: EnqueueJob) -> Self {
        Self { enqueue }
    }
}

#[async_trait]
impl Jobs for TracedJobs {
    async fn enqueue(&self, job: NewJob) -> Result<Uuid, AppError> {
        let headers: BTreeMap<String, String> = telemetry::trace_headers(&Span::current())
            .into_iter()
            .collect();
        let trace = if headers.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&headers).map_err(AppError::internal)?)
        };
        if job.unique_key().is_none() {
            return self.enqueue.execute(job, trace).await;
        }
        // Dropped half way, this would leave its key held with no job
        // queued, or its job queued with a key that soon expires. So it runs
        // in a task of its own, which ends before the key it took expires.
        // The caller waits for it, and is told how it ended.
        let limit = QUEUING_HOLD.to_std().map_err(AppError::internal)?;
        let enqueue = self.enqueue.clone();
        let queuing = async move { enqueue.execute(job, trace).await };
        let queuing = tokio::time::timeout(limit, telemetry::in_current_reports(queuing));
        tokio::spawn(queuing.in_current_span())
            .await
            .map_err(|err| AppError::internal(format!("queuing the job failed: {err}")))?
            .map_err(|_| AppError::internal(format!("the job was not queued within {limit:?}")))?
    }
}

/// Links `span`, a try's, to the trace that queued its job, as
/// [`TracedJobs`] wrote it down.
fn link(span: &Span, trace: &str) {
    match serde_json::from_str::<BTreeMap<String, String>>(trace) {
        Ok(headers) => telemetry::link_trace(span, |name| headers.get(name).map(String::as_str)),
        Err(err) => tracing::debug!(error = %err, "a job's trace cannot be read"),
    }
}

/// The handler of each kind of job, by name.
#[derive(Clone, Default)]
pub struct Handlers(BTreeMap<&'static str, Arc<dyn JobHandler>>);

impl Handlers {
    /// The handlers of one module, as its `job_handlers` lists them. Fails
    /// on a kind that has a handler already.
    pub fn add(
        &mut self,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> anyhow::Result<()> {
        for (kind, handler) in handlers {
            if self.0.insert(kind.name(), handler).is_some() {
                bail!("two handlers run {kind} jobs");
            }
        }
        Ok(())
    }

    /// Fails unless every kind of job in `catalog` has a handler, and every
    /// handler runs a kind in it: a job nothing runs would only ever die.
    pub fn check(&self, catalog: &JobCatalog) -> anyhow::Result<()> {
        let declared: Vec<&str> = catalog.kinds().iter().map(|kind| kind.name()).collect();
        let handled: Vec<&str> = self.0.keys().copied().collect();
        if declared != handled {
            bail!(
                "the modules declare the jobs {declared:?} but have handlers for {handled:?}: \
                 list each module's JOBS in job_catalog() and its job_handlers() in \
                 Modules::wire"
            );
        }
        Ok(())
    }

    fn get(&self, kind: JobKind) -> Option<Arc<dyn JobHandler>> {
        self.0.get(kind.name()).cloned()
    }
}

/// Runs the jobs that are due, up to its concurrency at once, each in a
/// task of its own. Every instance may run one: the queue's leases keep
/// two workers from running the same try.
#[derive(Clone)]
pub struct Worker {
    claim: ClaimJobs,
    finish: FinishJob,
    handlers: Arc<Handlers>,
    concurrency: u32,
    metrics: JobMetrics,
    heartbeat: Heartbeat,
}

impl Worker {
    /// A worker that runs `jobs`' jobs with `handlers`, `concurrency` at
    /// once. `Modules` checks the handlers against the catalog.
    pub fn new(jobs: &JobsUseCases, handlers: Handlers, concurrency: NonZeroU32) -> Self {
        Self {
            claim: jobs.claim_jobs.clone(),
            finish: jobs.finish_job.clone(),
            handlers: Arc::new(handlers),
            concurrency: concurrency.get(),
            metrics: JobMetrics::new(&global::meter(env!("CARGO_PKG_NAME"))),
            heartbeat: Heartbeat::reaching("the job worker", JOB_STALL),
        }
    }

    /// What [`run`](Self::run) beats each time round, and tells whether its
    /// last claim reached the queue: `bento work`'s probes read it. Until
    /// the first claim returns, it has not reached it. While every slot is
    /// busy, the worker claims nothing, and its last claim stands.
    pub fn heartbeat(&self) -> Heartbeat {
        self.heartbeat.clone()
    }

    /// Runs jobs until `shutdown` turns true, then waits for the tries in
    /// hand to end: each ends by its kind's timeout. A try that the process
    /// stops before it ends runs again once its lease runs out.
    pub async fn run(self, mut shutdown: watch::Receiver<bool>) {
        let _running = self.heartbeat.running();
        let mut tries = JoinSet::new();
        let mut poll = tokio::time::interval(JOB_POLL_INTERVAL);
        poll.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            self.heartbeat.beat();
            // Asked to stop, before this started or while it claimed.
            if *shutdown.borrow_and_update() {
                break;
            }
            while tries.try_join_next().is_some() {}
            let busy = u32::try_from(tries.len()).unwrap_or(u32::MAX);
            let free = self.concurrency.saturating_sub(busy);
            if free > 0 {
                let claimed = self.claim.execute(free).await;
                self.heartbeat.reached(claimed.is_ok());
                match claimed {
                    Ok(claims) => {
                        // As many as there was room for: there may be more.
                        let backlog = claims.len() == free as usize;
                        for claim in claims {
                            tries.spawn(self.clone().run_one(claim));
                        }
                        if backlog {
                            continue;
                        }
                    }
                    Err(err) => tracing::error!(
                        error = err.source().unwrap_or(&err),
                        details = ?err,
                        "claiming jobs failed"
                    ),
                }
            }
            tokio::select! {
                _ = poll.tick() => {}
                Some(_) = tries.join_next(), if !tries.is_empty() => {}
                // Checked at the top; a sender gone stops the worker too.
                changed = shutdown.changed() => if changed.is_err() { break },
            }
        }
        while tries.join_next().await.is_some() {}
        tracing::info!("job worker stopped");
    }

    /// Claims as many due jobs as the worker runs at once, runs them, and
    /// waits for every try to end. Returns how many it ran. For tests, which
    /// run the jobs a request queued: [`run`](Self::run) claims more as
    /// tries end.
    pub async fn run_due(&self) -> usize {
        let claims = match self.claim.execute(self.concurrency).await {
            Ok(claims) => claims,
            Err(err) => {
                tracing::error!(
                    error = err.source().unwrap_or(&err),
                    details = ?err,
                    "claiming jobs failed"
                );
                return 0;
            }
        };
        let ran = claims.len();
        let mut tries = JoinSet::new();
        for claim in claims {
            tries.spawn(self.clone().run_one(claim));
        }
        while tries.join_next().await.is_some() {}
        ran
    }

    /// One try of `claim`'s job, in a span of its own: a trace that links
    /// to the one that queued the job. Errors logged during it reach Sentry
    /// as `job <kind>`.
    async fn run_one(self, claim: Claim) {
        let kind = claim.kind();
        let job = claim.job();
        let name = format!("job {kind}");
        let span = tracing::info_span!(
            "job",
            otel.name = %name,
            otel.kind = "consumer",
            otel.status_code = Empty,
            job.id = %job.id(),
            job.kind = kind.name(),
            job.attempt = job.attempt(),
            job.outcome = Empty,
            error.type = Empty,
            trace_id = Empty,
        );
        if let Some(trace) = claim.trace() {
            link(&span, trace);
        }
        if let Some(trace_id) = telemetry::trace_id(&span) {
            span.record("trace_id", trace_id);
        }
        let id = job.id().to_string();
        let tags = [("job.id", id.as_str()), ("job.kind", kind.name())];
        let attempt = async {
            let started = Instant::now();
            let result = self.try_job(kind, job).await;
            let failure = result.as_ref().err().map(AppError::code);
            match self.finish.execute(&claim, result).await {
                Ok(outcome) => {
                    let span = Span::current();
                    span.record("job.outcome", outcome.as_str());
                    if let Some(code) = failure {
                        span.record("otel.status_code", "ERROR");
                        span.record("error.type", code);
                    }
                    self.metrics.record(kind, outcome, started.elapsed());
                }
                Err(err) => tracing::error!(
                    error = err.source().unwrap_or(&err),
                    details = ?err,
                    "ending the try failed; the job runs again once its lease runs out"
                ),
            }
        };
        telemetry::report_errors(&name, &tags, &span, attempt)
            .instrument(span.clone())
            .await;
    }

    /// Runs `job` with the handler of `kind`, in a task of its own, so that
    /// a panic fails the try rather than the worker, and stops it once the
    /// kind's timeout runs out. Both are errors to try again after.
    async fn try_job(&self, kind: JobKind, job: Job) -> Result<(), AppError> {
        let Some(handler) = self.handlers.get(kind) else {
            // `Modules` checks for this at startup: only a bug gets here.
            return Err(AppError::validation(
                "job.no_handler",
                format!("no handler runs {kind} jobs"),
            ));
        };
        // The handler's events are the job's: its span, and its reports.
        let task = tokio::spawn(
            telemetry::in_current_reports(async move { handler.handle(&job).await })
                .in_current_span(),
        );
        let abort = task.abort_handle();
        match tokio::time::timeout(kind.timeout(), task).await {
            Ok(Ok(result)) => result,
            Ok(Err(err)) => Err(AppError::internal(format!("the handler failed: {err}"))),
            Err(_) => {
                abort.abort();
                Err(AppError::internal(format!(
                    "the try took longer than {:?}",
                    kind.timeout()
                )))
            }
        }
    }
}

/// The buckets of `jobs.try.duration`, in seconds: from 5 ms to the
/// 5 minutes that a slow job's try may take.
const DURATION_BUCKETS: [f64; 15] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0,
];

/// The `jobs.try.duration` metric: how long each try of a job took, by
/// `job.kind` and by `outcome`: `done`, `retried` (failed, and will be
/// tried again) or `dead`. Its count is the number of tries.
#[derive(Clone)]
struct JobMetrics {
    duration: Histogram<f64>,
}

impl JobMetrics {
    fn new(meter: &Meter) -> Self {
        Self {
            duration: meter
                .f64_histogram("jobs.try.duration")
                .with_unit("s")
                .with_description(
                    "Duration of each try of a background job, by kind and outcome: done, \
                     retried or dead.",
                )
                .with_boundaries(DURATION_BUCKETS.to_vec())
                .build(),
        }
    }

    fn record(&self, kind: JobKind, outcome: Outcome, took: Duration) {
        self.duration.record(
            took.as_secs_f64(),
            &[
                KeyValue::new("job.kind", kind.name()),
                KeyValue::new("outcome", outcome.as_str()),
            ],
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use jobs_domain::{ClaimedJob, JobQueue, QueuedJob};
    use jobs_infrastructure::{InMemoryDeadJobRepository, InMemoryJobQueue, InMemoryUniqueKeys};
    use kernel::{
        Actor, Clock, ErrorKind, FixedClock, PageRequest, SystemClock, TimeDelta, Timestamp,
        testing::{ErrorEvent, FakeAuthorizer, TracedErrors},
    };
    use opentelemetry::{
        metrics::MeterProvider as _,
        trace::{SpanKind, TracerProvider as _},
    };
    use opentelemetry_sdk::{
        metrics::{
            InMemoryMetricExporter, SdkMeterProvider,
            data::{AggregatedMetrics, MetricData},
        },
        propagation::TraceContextPropagator,
        trace::{InMemorySpanExporter, SdkTracerProvider},
    };
    use tokio::sync::Semaphore;
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    /// A caller's trace, as W3C Trace Context writes it.
    const TRACEPARENT: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

    const WORKS: JobKind = JobKind::new("tests:Works");
    const SLOW: JobKind = JobKind::new("tests:Slow")
        .with_timeout(Duration::from_millis(20))
        .with_max_attempts(1);
    const PANICS: JobKind = JobKind::new("tests:Panics").with_max_attempts(1);

    /// Takes a moment, and counts its tries and how many ran at once.
    #[derive(Default)]
    struct Counted {
        running: AtomicUsize,
        most: AtomicUsize,
        done: AtomicUsize,
    }

    #[async_trait]
    impl JobHandler for Counted {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
            self.most.fetch_max(running, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
            self.running.fetch_sub(1, Ordering::SeqCst);
            self.done.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct Sleeps;

    #[async_trait]
    impl JobHandler for Sleeps {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok(())
        }
    }

    struct Panics;

    #[async_trait]
    impl JobHandler for Panics {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            panic!("a bug in the handler")
        }
    }

    /// Keeps the spans recorded on this thread until the guard drops.
    ///
    /// Every test that runs a try records its spans, even those that do not
    /// read them: tracing decides once, for the whole process, whether a
    /// span is recorded, asking whichever test reaches the span first.
    fn traced() -> (InMemorySpanExporter, tracing::subscriber::DefaultGuard) {
        global::set_text_map_propagator(TraceContextPropagator::new());
        let spans = InMemorySpanExporter::default();
        let tracer = SdkTracerProvider::builder()
            .with_simple_exporter(spans.clone())
            .build()
            .tracer("test");
        let subscriber = tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new("info"))
            .with(tracing_opentelemetry::layer().with_tracer(tracer));
        (spans, tracing::subscriber::set_default(subscriber))
    }

    /// The jobs module in memory, with a handler for each kind.
    struct Setup {
        jobs: JobsUseCases,
        handlers: Handlers,
        counted: Arc<Counted>,
    }

    fn setup() -> Setup {
        setup_with(Arc::new(InMemoryJobQueue::default()))
    }

    /// As [`setup`], with `queue`.
    fn setup_with(queue: Arc<dyn JobQueue>) -> Setup {
        let dead = Arc::new(InMemoryDeadJobRepository::default());
        let jobs = JobsUseCases::new(
            Arc::new(FakeAuthorizer::allow_all()),
            queue,
            dead.clone(),
            dead,
            Arc::new(InMemoryUniqueKeys::default()),
            JobCatalog::new([WORKS, SLOW, PANICS]).unwrap(),
            Arc::new(SystemClock),
            TimeDelta::days(90),
        );
        let counted = Arc::new(Counted::default());
        let mut handlers = Handlers::default();
        handlers
            .add([
                (WORKS, counted.clone() as Arc<dyn JobHandler>),
                (SLOW, Arc::new(Sleeps)),
                (PANICS, Arc::new(Panics)),
            ])
            .unwrap();
        handlers.check(&jobs.catalog).unwrap();
        Setup {
            jobs,
            handlers,
            counted,
        }
    }

    impl Setup {
        fn worker(&self, concurrency: u32) -> Worker {
            Worker::new(
                &self.jobs,
                self.handlers.clone(),
                NonZeroU32::new(concurrency).unwrap(),
            )
        }

        /// What a module queues its jobs through.
        fn port(&self) -> TracedJobs {
            TracedJobs::new(self.jobs.enqueue_job.clone())
        }

        async fn enqueue(&self, kind: JobKind) {
            self.port()
                .enqueue(NewJob::new(kind, &()).unwrap())
                .await
                .unwrap();
        }

        /// Each dead job's kind and error, by kind.
        async fn dead(&self) -> Vec<(String, String)> {
            let mut dead: Vec<_> = self
                .jobs
                .list_dead_jobs
                .execute(&Actor::system(), None, PageRequest::default())
                .await
                .unwrap()
                .into_items()
                .into_iter()
                .map(|job| (job.kind, job.error))
                .collect();
            dead.sort();
            dead
        }
    }

    #[test]
    fn every_kind_has_one_handler_and_every_handler_a_kind() {
        let catalog = JobCatalog::new([WORKS, SLOW]).unwrap();
        let sleeps = || -> Arc<dyn JobHandler> { Arc::new(Sleeps) };
        let mut handlers = Handlers::default();

        handlers.add([(WORKS, sleeps())]).unwrap();
        assert!(handlers.check(&catalog).is_err(), "nothing runs tests:Slow");
        handlers.add([(SLOW, sleeps())]).unwrap();
        handlers.check(&catalog).unwrap();
        assert!(
            handlers.add([(SLOW, sleeps())]).is_err(),
            "two for one kind"
        );
        handlers.add([(PANICS, sleeps())]).unwrap();
        assert!(
            handlers.check(&catalog).is_err(),
            "tests:Panics is not declared"
        );
    }

    /// During a rollout, the workers of two releases share the queue. The
    /// older one leaves a job of a kind that only the newer one declares,
    /// and the newer one runs it.
    #[tokio::test]
    async fn an_older_worker_leaves_a_newer_kinds_job_to_a_newer_worker() {
        const NEW: JobKind = JobKind::new("tests:New");
        let _traced = traced();
        let queue = Arc::new(InMemoryJobQueue::default());
        let dead = Arc::new(InMemoryDeadJobRepository::default());
        let now = SystemClock.now();
        let release = |kinds: &[JobKind], handler: Arc<Counted>, at| {
            let jobs = JobsUseCases::new(
                Arc::new(FakeAuthorizer::allow_all()),
                queue.clone(),
                dead.clone(),
                dead.clone(),
                Arc::new(InMemoryUniqueKeys::default()),
                JobCatalog::new(kinds.iter().copied()).unwrap(),
                Arc::new(FixedClock(at)),
                TimeDelta::days(90),
            );
            let mut handlers = Handlers::default();
            let handlers_of = kinds
                .iter()
                .map(|kind| (*kind, handler.clone() as Arc<dyn JobHandler>));
            handlers.add(handlers_of).unwrap();
            let worker = Worker::new(&jobs, handlers, NonZeroU32::new(4).unwrap());
            (jobs, worker)
        };
        let (older_ran, newer_ran) = (Arc::new(Counted::default()), Arc::new(Counted::default()));
        let (_, older) = release(&[WORKS], older_ran.clone(), now);
        let (newer, _) = release(&[WORKS, NEW], newer_ran.clone(), now);
        TracedJobs::new(newer.enqueue_job.clone())
            .enqueue(NewJob::new(NEW, &()).unwrap())
            .await
            .unwrap();

        assert_eq!(older.run_due().await, 0, "left for a newer worker");
        let later = now + TimeDelta::seconds(15);
        let (newer, newer_worker) = release(&[WORKS, NEW], newer_ran.clone(), later);
        assert_eq!(newer_worker.run_due().await, 1);

        assert_eq!(older_ran.done.load(Ordering::SeqCst), 0);
        assert_eq!(newer_ran.done.load(Ordering::SeqCst), 1);
        let dead = newer
            .list_dead_jobs
            .execute(&Actor::system(), None, PageRequest::default())
            .await
            .unwrap();
        assert!(dead.items().is_empty(), "{dead:?}");
    }

    #[tokio::test]
    async fn a_try_that_panics_or_runs_too_long_fails() {
        let _traced = traced();
        let setup = setup();
        setup.enqueue(SLOW).await;
        setup.enqueue(PANICS).await;

        assert_eq!(setup.worker(4).run_due().await, 2);

        let dead = setup.dead().await;
        assert_eq!(dead[0].0, "tests:Panics");
        assert!(
            dead[0].1.starts_with("internal: the handler failed: task ")
                && dead[0].1.contains("panicked"),
            "{}",
            dead[0].1
        );
        assert_eq!(
            dead[1],
            (
                "tests:Slow".to_owned(),
                "internal: the try took longer than 20ms".to_owned()
            )
        );
    }

    #[tokio::test]
    async fn runs_at_most_its_concurrency_at_once_and_ends_its_tries_when_stopped() {
        let _traced = traced();
        let setup = setup();
        for _ in 0..5 {
            setup.enqueue(WORKS).await;
        }
        let (stop, stopped) = watch::channel(false);
        let running = tokio::spawn(setup.worker(2).run(stopped));

        tokio::time::timeout(Duration::from_secs(10), async {
            while setup.counted.done.load(Ordering::SeqCst) < 5 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("every job ran");
        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("the worker stopped")
            .unwrap();

        let most = setup.counted.most.load(Ordering::SeqCst);
        assert!((1..=2).contains(&most), "{most} at once");
        assert!(setup.dead().await.is_empty());
    }

    #[tokio::test]
    async fn the_worker_has_not_reached_the_queue_until_its_first_claim() {
        let _traced = traced();
        let setup = setup();
        let worker = setup.worker(1);
        let heartbeat = worker.heartbeat();
        assert!(heartbeat.reachable().is_err(), "before its first claim");

        let (stop, stopped) = watch::channel(false);
        let running = tokio::spawn(worker.run(stopped));
        tokio::time::timeout(Duration::from_secs(10), async {
            while heartbeat.reachable().is_err() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("its first claim reached the queue");

        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("the worker stopped")
            .unwrap();
    }

    #[tokio::test]
    async fn a_worker_told_to_stop_before_it_starts_claims_nothing_and_returns() {
        let _traced = traced();
        let setup = setup();
        setup.enqueue(WORKS).await;
        // The sender stays, and never sends again.
        let (_stop, stopped) = watch::channel(true);

        tokio::time::timeout(Duration::from_secs(10), setup.worker(2).run(stopped))
            .await
            .expect("the worker returned");

        assert_eq!(setup.counted.done.load(Ordering::SeqCst), 0);
    }

    /// The in-memory queue, but for `fails`, which fails as a queue that
    /// does not answer does, and for a push, which waits for a permit.
    struct Failing {
        queue: InMemoryJobQueue,
        fails: &'static str,
        pushes: Semaphore,
    }

    impl Failing {
        fn on(fails: &'static str) -> Arc<Self> {
            Arc::new(Self {
                queue: InMemoryJobQueue::default(),
                fails,
                pushes: Semaphore::new(Semaphore::MAX_PERMITS),
            })
        }

        /// Fails nothing, and holds each push until the test gives a permit.
        fn holding_pushes() -> Arc<Self> {
            Arc::new(Self {
                queue: InMemoryJobQueue::default(),
                fails: "",
                pushes: Semaphore::new(0),
            })
        }

        fn check(&self, method: &str) -> Result<(), AppError> {
            if method == self.fails {
                Err(AppError::internal(std::io::Error::other(
                    "the queue did not answer",
                )))
            } else {
                Ok(())
            }
        }
    }

    #[async_trait]
    impl JobQueue for Failing {
        async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
            self.check("push")?;
            self.pushes.acquire().await.unwrap().forget();
            self.queue.push(job).await
        }

        async fn claim(
            &self,
            now: Timestamp,
            lease_until: Timestamp,
            limit: u32,
        ) -> Result<Vec<ClaimedJob>, AppError> {
            self.check("claim")?;
            self.queue.claim(now, lease_until, limit).await
        }

        async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
            self.check("complete")?;
            self.queue.complete(job).await
        }

        async fn retry(
            &self,
            job: &ClaimedJob,
            run_at: Timestamp,
            error: &str,
        ) -> Result<(), AppError> {
            self.check("retry")?;
            self.queue.retry(job, run_at, error).await
        }

        async fn pass_over(
            &self,
            job: &ClaimedJob,
            run_at: Timestamp,
            since: Timestamp,
        ) -> Result<(), AppError> {
            self.check("pass_over")?;
            self.queue.pass_over(job, run_at, since).await
        }
    }

    /// Dropped with its caller, it would leave a key that no job releases,
    /// and nothing queued.
    #[tokio::test(start_paused = true)]
    async fn a_unique_job_is_queued_though_its_caller_goes_away() {
        let queue = Failing::holding_pushes();
        let setup = setup_with(queue.clone());
        let unique = || NewJob::new(WORKS, &()).unwrap().unique_by("reports/1");

        let gone =
            tokio::time::timeout(Duration::from_millis(10), setup.port().enqueue(unique())).await;
        assert!(gone.is_err(), "it went away while its job was being queued");
        queue.pushes.add_permits(1);
        let second = setup.port().enqueue(unique()).await.unwrap();

        let queued = setup.jobs.claim_jobs.execute(10).await.unwrap();
        let ids: Vec<Uuid> = queued.iter().map(|claim| claim.job().id()).collect();
        assert_eq!(ids, [second], "one job, whose key is kept");
    }

    #[tokio::test(start_paused = true)]
    async fn queuing_a_unique_job_ends_before_its_key_expires() {
        let setup = setup_with(Failing::holding_pushes());
        let unique = NewJob::new(WORKS, &()).unwrap().unique_by("reports/1");
        let started = tokio::time::Instant::now();

        let err = setup.port().enqueue(unique).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(started.elapsed().as_secs(), 60);
    }

    /// Checks that `event` says `message`, with the queue's failure as its
    /// error, by which error trackers tell failures apart, and the whole
    /// error in `details`, since a JSON log keeps only an error's message.
    fn assert_queue_failed(event: &ErrorEvent, message: &str) {
        assert_eq!(event.message, message);
        assert_eq!(
            event.errors["error"],
            ["the queue did not answer"],
            "{event:?}"
        );
        let details = &event.fields["details"];
        assert!(
            details.contains("Internal") && details.contains("the queue did not answer"),
            "{details}"
        );
    }

    #[tokio::test]
    async fn a_claim_that_fails_is_logged_with_its_cause_as_the_error() {
        let traced = TracedErrors::start();
        let setup = setup_with(Failing::on("claim"));

        assert_eq!(setup.worker(2).run_due().await, 0);
        let (stop, stopped) = watch::channel(false);
        let running = tokio::spawn(setup.worker(2).run(stopped));
        tokio::time::timeout(Duration::from_secs(10), async {
            while traced.events().len() < 2 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the worker logged the claim that failed");
        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), running)
            .await
            .expect("the worker stopped")
            .unwrap();

        let events = traced.events();
        assert!(events.len() >= 2, "{events:?}");
        for event in &events {
            assert_queue_failed(event, "claiming jobs failed");
        }
    }

    #[tokio::test]
    async fn a_try_whose_end_cannot_be_saved_is_logged_with_its_cause_as_the_error() {
        let traced = TracedErrors::start();
        let setup = setup_with(Failing::on("complete"));
        setup.enqueue(WORKS).await;

        assert_eq!(setup.worker(2).run_due().await, 1);

        let events = traced.events();
        let [event] = events.as_slice() else {
            panic!("expected one event, got {events:?}");
        };
        assert_queue_failed(
            event,
            "ending the try failed; the job runs again once its lease runs out",
        );
    }

    #[tokio::test]
    async fn each_try_is_a_trace_of_its_own_that_links_to_the_one_that_queued_it() {
        let (spans, _traced) = traced();
        let setup = setup();

        let request = tracing::info_span!("request");
        telemetry::continue_trace(&request, |name| {
            (name == "traceparent").then_some(TRACEPARENT)
        });
        setup.enqueue(WORKS).instrument(request).await;
        setup.worker(1).run_due().await;

        let spans = spans.get_finished_spans().unwrap();
        let job = spans
            .iter()
            .find(|span| span.name == "job tests:Works")
            .expect("the try's span");
        let caller = "0af7651916cd43dd8448eb211c80319c";
        assert_eq!(job.span_kind, SpanKind::Consumer);
        assert_ne!(job.span_context.trace_id().to_string(), caller);
        let [link] = job.links.links.as_slice() else {
            panic!("expected one link, got {:?}", job.links);
        };
        assert_eq!(link.span_context.trace_id().to_string(), caller);
        let attribute = |key: &str| {
            job.attributes
                .iter()
                .find(|attribute| attribute.key.as_str() == key)
                .map(|attribute| attribute.value.to_string())
        };
        assert_eq!(attribute("job.kind").as_deref(), Some("tests:Works"));
        assert_eq!(attribute("job.attempt").as_deref(), Some("1"));
        assert_eq!(attribute("job.outcome").as_deref(), Some("done"));
    }

    #[test]
    fn tries_are_timed_by_kind_and_outcome() {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        let metrics = JobMetrics::new(&provider.meter("test"));
        let later = Outcome::Retried {
            at: Timestamp::UNIX_EPOCH,
        };

        metrics.record(WORKS, Outcome::Done, Duration::from_millis(30));
        metrics.record(WORKS, later, Duration::from_millis(10));
        metrics.record(WORKS, Outcome::Done, Duration::from_millis(20));
        provider.force_flush().unwrap();

        let mut points = Vec::new();
        for resource in exporter.get_finished_metrics().unwrap() {
            for scope in resource.scope_metrics() {
                for metric in scope.metrics() {
                    assert_eq!(metric.name(), "jobs.try.duration");
                    assert_eq!(metric.unit(), "s");
                    let AggregatedMetrics::F64(MetricData::Histogram(histogram)) = metric.data()
                    else {
                        panic!("not a histogram: {metric:?}");
                    };
                    for point in histogram.data_points() {
                        let attributes: Vec<_> = point
                            .attributes()
                            .map(|kv| format!("{}={}", kv.key, kv.value))
                            .collect();
                        points.push((attributes.join(","), point.count()));
                    }
                }
            }
        }
        points.sort();
        assert_eq!(
            points,
            [
                ("job.kind=tests:Works,outcome=done".to_owned(), 2),
                ("job.kind=tests:Works,outcome=retried".to_owned(), 1),
            ]
        );
    }
}
