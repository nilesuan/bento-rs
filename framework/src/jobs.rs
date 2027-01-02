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
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::bail;
use async_trait::async_trait;
use jobs_application::{
    ASK_AGAIN_AFTER, Claim, ClaimJobs, EnqueueJob, EnqueueOnce, Enqueued, FinishJob, JobsUseCases,
    NO_TURN_WHILE_OFF, Outcome, TakeTurn, Tried,
};
use jobs_domain::{Deliveries, JobCatalog, QUEUING_HOLD, WebhookDelivery};
use kernel::{
    Actor, AppError, ErrorKind, Feature, FeatureFlags, Job, JobHandler, JobKind, Jobs, NewJob,
};
use opentelemetry::{
    KeyValue, global,
    metrics::{Histogram, Meter},
};
use platform::{
    busy::OutOfTime,
    telemetry,
    tenants::{Whom, working_for, works_for},
};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, watch},
    task::{JoinHandle, JoinSet},
    time::MissedTickBehavior,
};
use tokio_util::task::TaskTracker;
use tracing::{Instrument, Span, field::Empty};
use uuid::Uuid;

use crate::{Heartbeat, switches::MODULE_OFF};

/// How often an idle worker looks for due jobs.
pub const JOB_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// How long the job worker may go without going round before it counts as
/// stuck. A round waits for a claim, then at most one [`JOB_POLL_INTERVAL`].
/// It makes a later claim, after ones that found nothing to run, only in its
/// first 3 seconds. A claim on Postgres waits at most 5 seconds for a
/// database connection; one on SQS or RabbitMQ takes no more jobs after 45
/// seconds, retries included, and returns those it took, or fails; once
/// RabbitMQ falls silent, one that waits for it fails within 25, by its
/// connection's heartbeat. Keeping the unique keys of the jobs it took, and
/// releasing those of the jobs that died, add at most 3 seconds each. A
/// minute leaves room for the rest, such as keeping a job that died.
pub const JOB_STALL: Duration = Duration::from_secs(60);

/// The longest that whoever queues a job waits for the queue to take it. A
/// broker that is short of memory, or that takes a connection and says no
/// more, would hold them for as long as it likes: a request until it times
/// out, though its caller could do without the job, and what runs on a timer
/// for ever. A little longer than the 5 seconds that a job queued in Postgres
/// waits for a database connection, whose own error then says what is wrong.
pub const ENQUEUE_TIMEOUT: Duration = Duration::from_secs(6);

/// The least that a job which gets no turn is put off for.
const SHORTEST_PUT_OFF: Duration = Duration::from_secs(1);

/// How many of the jobs that got no turn come back each second, for each
/// that may run at once. Those that need turns take longer than a fiftieth
/// of a second, as sending an email does, so while many wait, a turn that
/// ends finds its next job at once.
const BACK_A_SECOND: u32 = 50;

/// How long a job that was put off, or whose try failed, keeps its slot
/// while the queue takes it back. RabbitMQ takes it back as a new message,
/// and holds whoever publishes while it is short of memory or disk.
const TAKE_BACK_PATIENCE: Duration = Duration::from_secs(1);

/// The `kernel::Jobs` that every module gets: queues each job
/// with the trace that queues it, so that each of its tries links to it,
/// and fails if the queue has not taken it within [`ENQUEUE_TIMEOUT`]. The
/// job of a webhook's delivery is queued in the same way ([`Deliveries`]).
///
/// Queuing goes on, for up to [`QUEUING_HOLD`], though its caller was told
/// that it took too long, or was dropped, as a request is when its client
/// goes away. A job that the queue takes in the end runs.
#[derive(Clone)]
pub struct TracedJobs {
    enqueue: EnqueueJob,
    enqueue_once: EnqueueOnce,
    /// How long a caller waits.
    patience: Duration,
    /// The jobs being queued, each in a task of its own.
    queuing: TaskTracker,
}

impl TracedJobs {
    /// `request_timeout` is how long a request may take. A caller waits for
    /// half of it at most, so that a queue that does not answer makes no
    /// request time out which could do without its job, as deleting a file
    /// can.
    pub fn new(jobs: &JobsUseCases, request_timeout: Duration) -> Self {
        Self {
            enqueue: jobs.enqueue_job.clone(),
            enqueue_once: jobs.enqueue_once.clone(),
            patience: ENQUEUE_TIMEOUT.min(request_timeout / 2),
            queuing: TaskTracker::new(),
        }
    }

    /// Waits until each job being queued is queued or has failed, for as
    /// long as a caller would at most. Call it as the process ends, once
    /// nothing queues jobs any more: what it does not wait for is lost.
    pub async fn settled(&self) {
        self.queuing.close();
        let settled = tokio::time::timeout(self.patience, self.queuing.wait()).await;
        if settled.is_err() {
            tracing::warn!(
                jobs = self.queuing.len(),
                "stopping before the job queue has taken every job; it may never get those that \
                 are left"
            );
        }
    }

    /// Runs `queuing` in a task of its own, which nothing stops but the end
    /// of the process, and in the span and the error reports of whoever
    /// queues the job.
    fn spawn<T>(&self, queuing: impl Future<Output = T> + Send + 'static) -> JoinHandle<T>
    where
        T: Send + 'static,
    {
        self.queuing
            .spawn(telemetry::in_current_reports(queuing).in_current_span())
    }

    /// `job`, for whom the task works for: what a tenant's request queues is
    /// the tenant's too. It is asked here, since a job is queued in a task of
    /// its own, where nobody has said whom.
    fn for_whom_it_is(job: NewJob) -> Result<NewJob, AppError> {
        let Some(Whom::Tenant(tenant)) = works_for() else {
            // What the system does may name a tenant itself.
            return Ok(job);
        };
        match job.tenant() {
            Some(other) if other != tenant => Err(AppError::internal(format!(
                "work for one tenant queued a {} job for another",
                job.kind()
            ))),
            _ => Ok(job.in_tenant(tenant)),
        }
    }

    /// Runs `queuing` as [`spawn`](Self::spawn) does, and waits for its answer
    /// for as long as a caller does.
    async fn wait_for<T>(
        &self,
        queuing: impl Future<Output = Result<T, AppError>> + Send + 'static,
    ) -> Result<T, AppError>
    where
        T: Send + 'static,
    {
        tokio::time::timeout(self.patience, self.spawn(queuing))
            .await
            .map_err(|_| no_answer(self.patience))?
            .map_err(|err| AppError::internal(format!("queuing the job failed: {err}")))?
    }

    /// Queues `job` with the current trace.
    fn queue(
        &self,
        job: NewJob,
    ) -> impl Future<Output = Result<Enqueued, AppError>> + Send + 'static {
        let enqueue = self.enqueue.clone();
        in_time(async move { enqueue.execute_and_tell(job, current_trace()?).await })
    }

    /// As [`enqueue`](Jobs::enqueue), and says whether the id is that of
    /// `job`, or of another that holds its key.
    pub(crate) async fn enqueue_and_tell(&self, job: NewJob) -> Result<Enqueued, AppError> {
        let job = Self::for_whom_it_is(job)?;
        self.wait_for(self.queue(job)).await
    }
}

/// `queuing`, within [`QUEUING_HOLD`]. Cut short, it would leave a unique
/// job's key held with no job queued, or its job queued with a key that soon
/// expires, so it ends before the key it took does, and runs in a
/// [task](TracedJobs::spawn) that its caller does not stop. And a connection
/// to the broker that takes longer to open than a caller waits would never
/// open.
async fn in_time<T>(queuing: impl Future<Output = Result<T, AppError>>) -> Result<T, AppError> {
    let limit = QUEUING_HOLD.to_std().map_err(AppError::internal)?;
    tokio::time::timeout(limit, queuing)
        .await
        .map_err(|_| no_answer(limit))?
}

/// The trace that a job is queued with, as [`link`] reads it: the current
/// one's, if there is one.
fn current_trace() -> Result<Option<String>, AppError> {
    let headers: BTreeMap<String, String> = telemetry::trace_headers(&Span::current())
        .into_iter()
        .collect();
    if headers.is_empty() {
        return Ok(None);
    }
    let trace = serde_json::to_string(&headers).map_err(AppError::internal)?;
    Ok(Some(trace))
}

/// The error of a job that the queue has not taken within `waited`.
fn no_answer(waited: Duration) -> AppError {
    let cause = format!("the job queue did not answer within {waited:?}");
    AppError::internal(OutOfTime(cause))
}

#[async_trait]
impl Jobs for TracedJobs {
    async fn enqueue(&self, job: NewJob) -> Result<Uuid, AppError> {
        Ok(self.enqueue_and_tell(job).await?.id())
    }

    fn enqueue_without_waiting(&self, job: NewJob, failed: Box<dyn FnOnce(AppError) + Send>) {
        let job = match Self::for_whom_it_is(job) {
            Ok(job) => job,
            Err(err) => return failed(err),
        };
        let queuing = self.queue(job);
        self.spawn(async move {
            if let Err(err) = queuing.await {
                failed(err);
            }
        });
    }
}

#[async_trait]
impl Deliveries for TracedJobs {
    async fn queue_once(&self, delivery: WebhookDelivery, job: NewJob) -> Result<bool, AppError> {
        let job = Self::for_whom_it_is(job)?;
        let once = self.enqueue_once.clone();
        let queuing = async move { once.execute(&delivery, job, current_trace()?).await };
        self.wait_for(in_time(queuing)).await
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

/// The handler of each kind of job, and what may put its jobs off.
#[derive(Clone, Default)]
pub struct Handlers {
    by_name: BTreeMap<&'static str, Handles>,
    /// See [`with_tenants`](Self::with_tenants).
    with_tenants: bool,
}

/// What runs the jobs of a kind.
#[derive(Clone)]
struct Handles {
    handler: Arc<dyn JobHandler>,
    /// What turns its schedule on, if something does.
    switch: Option<Switch>,
    /// The turns that its jobs take, if they do.
    turns: Option<Turns>,
}

impl Handlers {
    /// The handlers of one module, as its `job_handlers` lists them. Fails
    /// on a kind that has a handler already.
    pub fn add(
        &mut self,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> anyhow::Result<()> {
        self.add_with(None, handlers)
    }

    fn add_with(
        &mut self,
        turns: Option<&Turns>,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> anyhow::Result<()> {
        for (kind, handler) in handlers {
            let handles = Handles {
                handler,
                switch: None,
                turns: turns.cloned(),
            };
            if self.by_name.insert(kind.name(), handles).is_some() {
                bail!("two handlers run {kind} jobs");
            }
        }
        Ok(())
    }

    /// As [`add`](Self::add), for handlers that hold something scarce for
    /// as long as they run, such as a database connection: at most `at_once`
    /// of their jobs run at a time in this process, and take as many of the
    /// worker's slots, however many are due and however long each runs. Any
    /// other is put off at once, with no try counted.
    ///
    /// The jobs put off come back one after another, [`BACK_A_SECOND`] for
    /// each of `at_once`, and none within [`SHORTEST_PUT_OFF`]. So those of
    /// a burst run within seconds. And once each job of a backlog has come
    /// up, the backlog costs the worker no more than that many claims a
    /// second, however long it is, and leaves it time for other jobs.
    pub fn add_at_most(
        &mut self,
        at_once: NonZeroU32,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> anyhow::Result<()> {
        self.add_in_turns(at_once, "job.no_turn", handlers)
    }

    /// As [`add_at_most`](Self::add_at_most), for the handlers of a module
    /// that is off in this process, and may be on in another.
    pub(crate) fn add_at_most_while_off(
        &mut self,
        at_once: NonZeroU32,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> anyhow::Result<()> {
        self.add_in_turns(at_once, NO_TURN_WHILE_OFF, handlers)
    }

    /// Adds `handlers`, of whose jobs `at_once` run at a time. One that finds
    /// no turn free is put off with an error of the code `no_turn`.
    fn add_in_turns(
        &mut self,
        at_once: NonZeroU32,
        no_turn: &'static str,
        handlers: impl IntoIterator<Item = (JobKind, Arc<dyn JobHandler>)>,
    ) -> anyhow::Result<()> {
        let turns = Turns {
            free: Arc::new(Semaphore::new(usize::try_from(at_once.get())?)),
            line: Arc::new(Line::new(at_once)),
            no_turn,
        };
        self.add_with(Some(&turns), handlers)
    }

    /// Has each run of the schedule of `kind`, whoever queued it, ask `features`
    /// at its turn whether `feature` is still on, and drops it if not: the
    /// feature turns the schedule on, which is to stop once it is off. Where
    /// nothing can tell, the run waits. A job of the kind that is for other work
    /// asks nothing. A kind without a handler, of a module that is not built,
    /// stays without.
    pub(crate) fn run_while_on(
        &mut self,
        kind: JobKind,
        feature: Feature,
        features: Arc<dyn FeatureFlags>,
    ) {
        if let Some(handles) = self.by_name.get_mut(kind.name()) {
            handles.switch = Some(Switch { feature, features });
        }
    }

    /// Fails unless every kind of job in `catalog` has a handler, and every
    /// handler runs a kind in it: a job nothing runs would only ever die.
    pub fn check(&self, catalog: &JobCatalog) -> anyhow::Result<()> {
        let declared: Vec<&str> = catalog.kinds().iter().map(|kind| kind.name()).collect();
        let handled: Vec<&str> = self.by_name.keys().copied().collect();
        if declared != handled {
            bail!(
                "the modules declare the jobs {declared:?} but have handlers for {handled:?}: \
                 a module names its JOBS in its Manifest, and gives their handlers in its Parts"
            );
        }
        Ok(())
    }

    /// The same, in a process that has tenants, and runs their jobs. One that
    /// has none would find nothing of theirs, and leaves their jobs to one
    /// that does, as while servers restart one after another to turn tenants
    /// on.
    pub(crate) fn with_tenants(&mut self) {
        self.with_tenants = true;
    }

    fn get(&self, kind: JobKind) -> Option<&Handles> {
        self.by_name.get(kind.name())
    }
}

/// How long the store of the flags has to say whether the feature of a schedule
/// is on, at the turn of a run. One that hangs would otherwise take a worker's
/// slot for good.
const FLAG_ANSWERS_WITHIN: Duration = Duration::from_secs(10);

/// What turns a schedule on: see [`Handlers::run_while_on`].
#[derive(Clone)]
struct Switch {
    feature: Feature,
    features: Arc<dyn FeatureFlags>,
}

impl Switch {
    /// Whether the feature is on. Fails, so as to put the run off, where
    /// nothing can tell.
    async fn is_on(&self) -> Result<bool, AppError> {
        let (features, system) = (&self.features, Actor::system());
        let asked = features.still_on(&system, self.feature);
        let answer = tokio::time::timeout(FLAG_ANSWERS_WITHIN, asked).await;
        let too_late = |_| {
            let within = FLAG_ANSWERS_WITHIN;
            Err(AppError::internal(format!("no answer within {within:?}")))
        };
        match answer.unwrap_or_else(too_late) {
            // An outage would use up every try within minutes.
            Err(err) if err.kind() == ErrorKind::Internal => {
                tracing::warn!(
                    error = err.source().unwrap_or(&err),
                    details = ?err,
                    feature = self.feature.name(),
                    "could not tell whether the feature of a schedule is on; the job is put off \
                     for some seconds"
                );
                Err(AppError::too_many_requests(
                    "job.feature_unreadable",
                    "nothing can tell whether its feature is on",
                    ASK_AGAIN_AFTER,
                ))
            }
            // Also where its module is off in this process: another may have
            // it on.
            answer => answer,
        }
    }
}

/// The turns that the jobs of some kinds take: see [`Handlers::add_at_most`].
#[derive(Clone)]
struct Turns {
    /// One for each job that may run.
    free: Arc<Semaphore>,
    /// Where a job that finds none free waits, in the queue.
    line: Arc<Line>,
    /// The code of its error.
    no_turn: &'static str,
}

impl Turns {
    /// Takes a turn, for as long as what this returns is kept. Fails, so as to
    /// put the job off, where none is free.
    fn take(&self) -> Result<OwnedSemaphorePermit, AppError> {
        self.free.clone().try_acquire_owned().map_err(|_| {
            AppError::too_many_requests(
                self.no_turn,
                "as many of these jobs as may run at once are running",
                self.line.join(),
            )
        })
    }
}

/// When the jobs that got no turn come back: one after another, however
/// many there are.
struct Line {
    /// The time from one to the next.
    spacing: Duration,
    /// When the next one to join may come back.
    end: Mutex<tokio::time::Instant>,
}

impl Line {
    /// The line for jobs of which `at_once` may run at a time.
    fn new(at_once: NonZeroU32) -> Self {
        Self {
            spacing: Duration::from_secs(1) / BACK_A_SECOND / at_once.get(),
            end: Mutex::new(tokio::time::Instant::now()),
        }
    }

    /// Takes the next place, and returns how long it is until then.
    fn join(&self) -> Duration {
        let now = tokio::time::Instant::now();
        let mut end = self.end.lock().unwrap_or_else(PoisonError::into_inner);
        let place = (*end).max(now + SHORTEST_PUT_OFF);
        *end = place + self.spacing;
        place - now
    }
}

/// Runs the jobs that are due, up to its concurrency at once, each in a
/// task of its own. Every instance may run one: the queue's leases keep
/// two workers from running the same try.
#[derive(Clone)]
pub struct Worker {
    claim: ClaimJobs,
    turn: TakeTurn,
    finish: FinishJob,
    handlers: Arc<Handlers>,
    concurrency: u32,
    /// The endings of tries that did not succeed, each in a task of its own
    /// until the queue has taken the job back, or it is kept as a dead job.
    endings: TaskTracker,
    metrics: JobMetrics,
    heartbeat: Heartbeat,
}

impl Worker {
    /// A worker that runs `jobs`' jobs with `handlers`, `concurrency` at
    /// once. `Modules` checks the handlers against the catalog.
    pub fn new(jobs: &JobsUseCases, handlers: Handlers, concurrency: NonZeroU32) -> Self {
        Self {
            claim: jobs.claim_jobs.clone(),
            turn: jobs.take_turn.clone(),
            finish: jobs.finish_job.clone(),
            handlers: Arc::new(handlers),
            concurrency: concurrency.get(),
            endings: TaskTracker::new(),
            metrics: JobMetrics::new(&global::meter(env!("CARGO_CRATE_NAME"))),
            heartbeat: Heartbeat::reaching("the job worker", JOB_STALL),
        }
    }

    /// What [`run`](Self::run) beats each time round, and tells whether its
    /// last claim reached the queue: `work`'s probes read it. Until
    /// the first claim returns, it has not reached it. While every slot is
    /// busy, the worker claims nothing, and its last claim stands.
    pub fn heartbeat(&self) -> Heartbeat {
        self.heartbeat.clone()
    }

    /// Runs jobs until `shutdown` turns true, then waits for the tries in
    /// hand to end, each by its kind's timeout, and for the queue to take
    /// back the jobs that go back to it. A job that the process leaves
    /// before that, as when it is killed, runs again once its lease runs
    /// out.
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
        self.all_ended(tries).await;
        tracing::info!("job worker stopped");
    }

    /// Waits for each of `tries` to end, and for what is left of the endings
    /// of those that did not succeed.
    async fn all_ended(&self, mut tries: JoinSet<()>) {
        while tries.join_next().await.is_some() {}
        self.endings.close();
        self.endings.wait().await;
    }

    /// Claims as many due jobs as the worker runs at once, runs them, and
    /// waits until each is done, back in the queue or dead. Returns the kind
    /// of each it ran. For tests, which run the jobs a request queued:
    /// [`run`](Self::run) claims more as tries end.
    pub async fn run_due(&self) -> Vec<JobKind> {
        let claims = match self.claim.execute(self.concurrency).await {
            Ok(claims) => claims,
            Err(err) => {
                tracing::error!(
                    error = err.source().unwrap_or(&err),
                    details = ?err,
                    "claiming jobs failed"
                );
                return Vec::new();
            }
        };
        let ran = claims.iter().map(Claim::kind).collect();
        let mut tries = JoinSet::new();
        for claim in claims {
            tries.spawn(self.clone().run_one(claim));
        }
        self.all_ended(tries).await;
        ran
    }

    /// One try of `claim`'s job, in a span of its own: a trace that links
    /// to the one that queued the job. Errors logged during it reach Sentry
    /// as `job <kind>`. It waits up to [`TAKE_BACK_PATIENCE`] for the queue
    /// to take the job back, which goes on after that.
    async fn run_one(self, mut claim: Claim) {
        let kind = claim.kind();
        let job = claim.job();
        let name = format!("job {kind}");
        // The try's number is signed, since `tracing-opentelemetry` exports
        // an unsigned one as text.
        let span = tracing::info_span!(
            "job",
            otel.name = %name,
            otel.kind = "consumer",
            otel.status_code = Empty,
            job.id = %job.id(),
            job.kind = kind.name(),
            job.attempt = i64::from(job.attempt()),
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
            let result = self.attempt(&mut claim).await;
            let done = result.is_ok();
            let ending = self.clone().end(claim, result, started);
            if done {
                ending.await;
            } else {
                let ending = telemetry::in_current_reports(ending).in_current_span();
                let ending = self.endings.spawn(ending);
                let _ = tokio::time::timeout(TAKE_BACK_PATIENCE, ending).await;
            }
        };
        telemetry::report_errors(&name, &tags, &span, attempt)
            .instrument(span.clone())
            .await;
    }

    /// Ends the try of `claim`'s job, which `started` then and ended with
    /// `result`, and records how it ended in the job's span and metrics.
    async fn end(self, claim: Claim, result: Result<(), AppError>, started: Instant) {
        // Another process may have the job's module on.
        let left = matches!(&result, Err(err) if err.code() == MODULE_OFF);
        let put_off = left || matches!(&result, Err(err) if err.retry_after().is_some());
        let failure = result.as_ref().err().map(AppError::code);
        let ended = match &result {
            Err(why) if left => self.finish.leave(&claim, why).await,
            _ => self.finish.execute(&claim, result).await,
        };
        match ended {
            Ok(outcome) => {
                let span = Span::current();
                span.record("job.outcome", outcome.as_str());
                // A job put off did not fail: it has yet to be tried.
                let yet_to_run = matches!(outcome, Outcome::PutOff { .. });
                if let Some(code) = failure.filter(|_| !yet_to_run) {
                    span.record("otel.status_code", "ERROR");
                    span.record("error.type", code);
                }
                self.metrics
                    .record(claim.kind(), outcome, started.elapsed());
            }
            // Of each job that waits, while the queue takes none back: too
            // many to report as errors.
            Err(err) if put_off => tracing::warn!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                "could not put the job off; it runs again once its lease runs out"
            ),
            Err(err) => tracing::error!(
                error = err.source().unwrap_or(&err),
                details = ?err,
                "ending the try failed; the job runs again once its lease runs out"
            ),
        }
    }

    /// Tries `claim`'s job, if nothing puts it off. What may do so is asked
    /// before the kind's timeout begins, and the schedule of a run last: a run
    /// that has begun is for the newest time until then, however often it is
    /// put off after that.
    async fn attempt(&self, claim: &mut Claim) -> Result<(), AppError> {
        let kind = claim.kind();
        let Some(handles) = self.handlers.get(kind) else {
            // `Modules` checks for this at startup: only a bug gets here.
            return Err(AppError::validation(
                "job.no_handler",
                format!("no handler runs {kind} jobs"),
            ));
        };
        if claim.job().tenant().is_some() && !self.handlers.with_tenants {
            return Err(AppError::conflict(
                MODULE_OFF,
                "tenants are off in this process, and may be on in another",
            ));
        }
        if let Some(switch) = &handles.switch
            && self.turn.is_a_run(claim)
            && !switch.is_on().await?
        {
            return Ok(());
        }
        let turn = handles.turns.as_ref().map(Turns::take).transpose()?;
        let handler = handles.handler.clone();
        let try_it = |job| try_job(kind, handler, turn, job);
        self.turn.execute(claim, try_it).await
    }
}

/// Runs `job` with `handler`, in a task of its own, so that a panic fails the
/// try rather than the worker, and stops it once the timeout of `kind` runs
/// out. Both are errors to try again after. The task keeps `turn` until it has
/// ended, also where it was stopped.
async fn try_job(
    kind: JobKind,
    handler: Arc<dyn JobHandler>,
    turn: Option<OwnedSemaphorePermit>,
    job: Job,
) -> Tried {
    // What it reads and writes is that of whom the job works for.
    let handling = working_for(job.tenant(), async move {
        let _turn = turn;
        handler.handle(&job).await
    });
    // The handler's events are the job's: its span, and its reports.
    let task = tokio::spawn(telemetry::in_current_reports(handling).in_current_span());
    let abort = task.abort_handle();
    match tokio::time::timeout(kind.timeout(), task).await {
        Ok(Ok(result)) => Tried::Ended(result),
        Ok(Err(err)) => Tried::Ended(Err(AppError::internal(format!(
            "the handler failed: {err}"
        )))),
        Err(_) => {
            abort.abort();
            Tried::Stopped(AppError::internal(format!(
                "the try took longer than {:?}",
                kind.timeout()
            )))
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
/// tried again), `dead`, or `put_off` (could not run yet, and will be
/// tried later). The count of the first three is the number of tries.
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
                     retried, dead or put_off.",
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
    use std::{
        future::{pending, ready},
        sync::atomic::{AtomicUsize, Ordering},
    };

    use jobs_application::Progress;
    use jobs_domain::{
        Backlog, ClaimedJob, JobId, JobQueue, QueuedJob, Run, Schedules as _, Turn, retry_delay,
    };
    use jobs_infrastructure::{
        InMemoryDeadJobRepository, InMemoryJobQueue, InMemorySchedules, InMemoryUniqueKeys,
    };
    use kernel::{
        Actor, Clock, ErrorKind, Feature, FixedClock, PageRequest, Schedule, ScheduledRun,
        SystemClock, TenantId, TimeDelta, Timestamp, When,
        testing::{ErrorEvent, FakeAuthorizer, FakeFeatures, TracedErrors},
        webhooks::{Check, IncomingWebhook},
    };
    use notifications_domain::{
        DeliveryError, Email, EmailAddress, Message, Notification, Subject, jobs::SEND_EMAIL,
    };
    use opentelemetry::{
        baggage::BaggageExt as _,
        metrics::MeterProvider as _,
        trace::{SpanKind, Status, TracerProvider as _},
    };
    use opentelemetry_sdk::{
        metrics::{
            InMemoryMetricExporter, SdkMeterProvider,
            data::{AggregatedMetrics, MetricData},
        },
        trace::{InMemorySpanExporter, SdkTracerProvider},
    };
    use tokio::sync::{Notify, Semaphore};
    use tracing_opentelemetry::OpenTelemetrySpanExt as _;
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;
    use crate::{DeadJobs, observability::propagate_by_default, switches::FeaturesOff};

    /// A caller's trace, as W3C Trace Context writes it.
    const TRACEPARENT: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

    const WORKS: JobKind = JobKind::new("tests:Works");
    const SLOW: JobKind = JobKind::new("tests:Slow")
        .with_timeout(Duration::from_millis(20))
        .with_max_attempts(1);
    const PANICS: JobKind = JobKind::new("tests:Panics").with_max_attempts(1);
    const OTHER: JobKind = JobKind::new("tests:Other");
    /// Runs on a schedule. A try of it takes less than what says whether a
    /// feature is on may.
    const SWEEP: JobKind = JobKind::new("tests:Sweep").with_timeout(Duration::from_secs(5));
    const EACH_MINUTE: Schedule = Schedule::always(SWEEP, When::every_minutes(1));
    /// What may turn that schedule on.
    const SWEEPING: Feature = Feature::new("tests:Sweeping", "Sweep.").all_or_nothing();

    /// `APP_REQUEST_TIMEOUT_SECS`, by default.
    const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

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

    /// Fails each of its jobs' tries.
    struct Fails;

    #[async_trait]
    impl JobHandler for Fails {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            Err(AppError::internal("tests: it did not work"))
        }
    }

    /// Asks for each of its jobs to be run in a minute.
    struct NotYet;

    #[async_trait]
    impl JobHandler for NotYet {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            let wait = Duration::from_secs(60);
            Err(AppError::too_many_requests("tests.busy", "not yet", wait))
        }
    }

    /// Asks for each of its jobs to go to a process that has its module on.
    struct ForAnother;

    #[async_trait]
    impl JobHandler for ForAnother {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            Err(AppError::conflict(MODULE_OFF, "the module is off here"))
        }
    }

    /// Says that it runs, then waits to be let go.
    #[derive(Default)]
    struct WaitsToEnd {
        started: Notify,
        go: Notify,
        ended: AtomicUsize,
    }

    #[async_trait]
    impl JobHandler for WaitsToEnd {
        async fn handle(&self, _: &Job) -> Result<(), AppError> {
            self.started.notify_one();
            self.go.notified().await;
            self.ended.fetch_add(1, Ordering::SeqCst);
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
        propagate_by_default();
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

    /// How each try that has ended did, by its span.
    fn outcomes(spans: &InMemorySpanExporter) -> Vec<String> {
        let spans = spans.get_finished_spans().unwrap();
        let attributes = spans.iter().flat_map(|span| &span.attributes);
        attributes
            .filter(|attribute| attribute.key.as_str() == "job.outcome")
            .map(|attribute| attribute.value.to_string())
            .collect()
    }

    /// The status of each try's span, in the order they ended, then how the
    /// try did, and the code of its error if it says one.
    fn traces(spans: &InMemorySpanExporter) -> Vec<(Status, Vec<String>)> {
        let spans = spans.get_finished_spans().unwrap();
        let tries = spans.iter().filter(|span| span.name.starts_with("job "));
        tries
            .map(|span| {
                let says = ["job.outcome", "error.type"].into_iter().filter_map(|key| {
                    let mut attributes = span.attributes.iter();
                    attributes.find(|attribute| attribute.key.as_str() == key)
                });
                let says = says.map(|attribute| attribute.value.to_string());
                (span.status.clone(), says.collect())
            })
            .collect()
    }

    /// The jobs module in memory, with a handler for each kind.
    struct Setup {
        jobs: JobsUseCases,
        schedules: Arc<InMemorySchedules>,
        handlers: Handlers,
        counted: Arc<Counted>,
    }

    fn setup() -> Setup {
        setup_with(Arc::new(InMemoryJobQueue::default()))
    }

    /// As [`setup`], with `queue`.
    fn setup_with(queue: Arc<dyn JobQueue>) -> Setup {
        setup_at(queue, Arc::new(SystemClock))
    }

    /// As [`setup`], with `queue`, by `clock`.
    fn setup_at(queue: Arc<dyn JobQueue>, clock: Arc<dyn Clock>) -> Setup {
        let dead = Arc::new(InMemoryDeadJobRepository::default());
        let schedules = Arc::new(InMemorySchedules::default());
        let jobs = JobsUseCases::new(
            Arc::new(FakeAuthorizer::allow_all()),
            queue,
            dead.clone(),
            dead,
            Arc::new(InMemoryUniqueKeys::default()),
            schedules.clone(),
            JobCatalog::new([WORKS, SLOW, PANICS, OTHER, SWEEP])
                .unwrap()
                .with_schedules([EACH_MINUTE]),
            clock,
            TimeDelta::days(90),
        );
        let counted = Arc::new(Counted::default());
        let mut handlers = Handlers::default();
        handlers
            .add([
                (WORKS, counted.clone() as Arc<dyn JobHandler>),
                (SLOW, Arc::new(Sleeps)),
                (PANICS, Arc::new(Panics)),
                (OTHER, counted.clone()),
                (SWEEP, counted.clone()),
            ])
            .unwrap();
        handlers.check(&jobs.catalog).unwrap();
        Setup {
            jobs,
            schedules,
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
            TracedJobs::new(&self.jobs, REQUEST_TIMEOUT)
        }

        async fn enqueue(&self, kind: JobKind) {
            self.port()
                .enqueue(NewJob::new(kind, &()).unwrap())
                .await
                .unwrap();
        }

        /// The job that [`EACH_MINUTE`] queues itself, for the minute that has
        /// come last.
        async fn own_run(&self) -> NewJob {
            let begin = self.schedules.pass(SWEEP.name(), Timestamp::UNIX_EPOCH);
            begin.await.unwrap();
            let look = self.jobs.queue_scheduled_job(Arc::new(FakeFeatures::off()));
            let (mut progress, mut own) = (Progress::default(), None);
            let looked = look.execute(EACH_MINUTE, &mut progress, |job| {
                own = Some(job);
                ready(Err(AppError::internal("the test keeps it")))
            });
            looked.await.unwrap_err();
            own.expect("a minute has come")
        }

        /// What comes of the first try of `job`, as the worker gets it from
        /// the use case that runs it.
        async fn attempt(&self, job: NewJob) -> Result<(), AppError> {
            self.port().enqueue(job).await.unwrap();
            let worker = self.worker(1);
            let mut claims = worker.claim.execute(1).await.unwrap();
            worker.attempt(&mut claims[0]).await
        }

        fn ran(&self) -> usize {
            self.counted.done.load(Ordering::SeqCst)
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

    /// The first try of a job of `kind`.
    fn first_try(kind: JobKind) -> Job {
        Job::new(Uuid::now_v7(), kind, "null", 1, Timestamp::UNIX_EPOCH)
    }

    /// `handler`, for `WORKS` and `SLOW` jobs that take turns, `at_once` at
    /// a time.
    fn taking_turns(at_once: u32, handler: &Arc<impl JobHandler + 'static>) -> Handlers {
        let at_once = NonZeroU32::new(at_once).unwrap();
        let kinds = [WORKS, SLOW].map(|kind| (kind, handler.clone() as Arc<dyn JobHandler>));
        let mut handlers = Handlers::default();
        handlers.add_at_most(at_once, kinds).unwrap();
        handlers
    }

    /// Runs a job of `kind` once it has a turn, as the worker does.
    async fn take_a_turn(handlers: &Handlers, kind: JobKind) -> Result<(), AppError> {
        let handles = handlers.get(kind).unwrap();
        let _turn = handles.turns.as_ref().unwrap().take()?;
        handles.handler.handle(&first_try(kind)).await
    }

    /// What says whether a feature is on, and hangs.
    struct Silent;

    #[async_trait]
    impl FeatureFlags for Silent {
        async fn is_on(&self, _: &Actor, _: Feature) -> bool {
            pending().await
        }

        async fn is_on_for_anyone(&self, _: Feature) -> bool {
            pending().await
        }

        async fn check(&self, _: &Actor, _: Feature) -> Result<bool, AppError> {
            pending().await
        }
    }

    /// A run that `Err`s is put off for so long, with no try counted.
    #[tokio::test(start_paused = true)]
    async fn a_run_goes_if_its_feature_is_on_and_waits_if_nothing_can_tell() {
        let asks: [(Arc<dyn FeatureFlags>, _, _); 5] = [
            (Arc::new(FakeFeatures::on(&[SWEEPING])), Ok(()), 1),
            (Arc::new(FakeFeatures::off()), Ok(()), 0),
            (
                Arc::new(FakeFeatures::unreadable()),
                Err(Some(ASK_AGAIN_AFTER)),
                0,
            ),
            (Arc::new(Silent), Err(Some(ASK_AGAIN_AFTER)), 0),
            // The worker leaves it for a process that has its module on.
            (Arc::new(FeaturesOff), Err(None), 0),
        ];
        for (number, (features, becomes, runs)) in asks.into_iter().enumerate() {
            let _traced = traced();
            let mut setup = setup();
            setup.handlers.run_while_on(SWEEP, SWEEPING, features);

            let run = setup.attempt(setup.own_run().await).await;

            assert_eq!(run.map_err(|err| err.retry_after()), becomes, "{number}");
            assert_eq!(setup.ran(), runs, "{number}");
            // A job of the kind that a request queued has nothing to do with
            // the schedule, nor with what turns it on.
            let for_other_work = NewJob::new(SWEEP, &"the north shop").unwrap();
            setup.attempt(for_other_work).await.unwrap();
            assert_eq!(setup.ran(), runs + 1, "{number}");
        }
    }

    /// Else it would run for the time that had come by then, hours later too,
    /// and the newer ones have no run.
    #[tokio::test(start_paused = true)]
    async fn a_run_that_waits_for_its_feature_or_for_a_turn_has_not_begun() {
        let _traced = traced();
        let setup_with = |features: FakeFeatures| {
            let mut setup = setup();
            let counted = setup.counted.clone() as Arc<dyn JobHandler>;
            setup.handlers = Handlers::default();
            let turns = setup
                .handlers
                .add_at_most(NonZeroU32::MIN, [(SWEEP, counted)]);
            turns.unwrap();
            let features = Arc::new(features);
            setup.handlers.run_while_on(SWEEP, SWEEPING, features);
            setup
        };
        let unreadable = setup_with(FakeFeatures::unreadable());
        let taken = setup_with(FakeFeatures::on(&[SWEEPING]));
        let turns = taken.handlers.get(SWEEP).unwrap().turns.clone().unwrap();
        let _only_one = turns.take().unwrap();

        for (setup, code) in [
            (unreadable, "job.feature_unreadable"),
            (taken, "job.no_turn"),
        ] {
            let waits = setup.attempt(setup.own_run().await).await;
            assert_eq!(waits.unwrap_err().code(), code);

            let (kind, job) = (SWEEP.name(), JobId::generate());
            let other = Run {
                id: Uuid::now_v7(),
                job,
                time: Timestamp::UNIX_EPOCH,
                queued_at: Some(Timestamp::UNIX_EPOCH),
            };
            let now = SystemClock.now();
            let turn = setup
                .schedules
                .begin_run(kind, other, now, TimeDelta::hours(1));
            assert!(matches!(turn.await.unwrap(), Turn::Begun(_)), "{code}");
        }
    }

    /// Where a try was stopped, a thread of its handler, or a statement in a
    /// database, may still be at work.
    #[tokio::test(start_paused = true)]
    async fn the_next_run_waits_for_a_while_where_the_last_took_too_long() {
        let _traced = traced();
        let handlers: [(Arc<dyn JobHandler>, &str); 2] = [
            (Arc::new(Sleeps), "job.not_its_turn"),
            (Arc::new(Fails), "internal"),
        ];
        for (handler, becomes_of_the_next) in handlers {
            let mut setup = setup();
            setup.handlers = Handlers::default();
            setup.handlers.add([(SWEEP, handler)]).unwrap();
            let failed = setup.attempt(setup.own_run().await).await;
            assert_eq!(failed.unwrap_err().code(), "internal");

            let run = ScheduledRun {
                time: SystemClock.now(),
            };
            let next = setup.attempt(run.job(SWEEP).unwrap()).await;

            assert_eq!(next.unwrap_err().code(), becomes_of_the_next);
        }
    }

    // Here and below, a paused clock moves only while every task waits.
    #[tokio::test(start_paused = true)]
    async fn jobs_that_take_turns_run_as_many_at_once_as_they_may() {
        let counted = Arc::new(Counted::default());
        let handlers = taking_turns(2, &counted);

        for ran_before in [0, 2] {
            assert_eq!(counted.done.load(Ordering::SeqCst), ran_before);
            let mut tries = JoinSet::new();
            for kind in [WORKS, SLOW, WORKS, SLOW, WORKS] {
                let handlers = handlers.clone();
                tries.spawn(async move { take_a_turn(&handlers, kind).await });
            }
            let ended = tries.join_all().await;
            let put_off: Vec<_> = ended
                .iter()
                .filter_map(|ended| ended.as_ref().err())
                .collect();
            assert_eq!(put_off.len(), 3, "{ended:?}");
            assert!(put_off.iter().all(|err| err.code() == "job.no_turn"));
        }

        assert_eq!(counted.done.load(Ordering::SeqCst), 4, "two each time");
        assert_eq!(counted.most.load(Ordering::SeqCst), 2, "of both kinds");
    }

    #[tokio::test(start_paused = true)]
    async fn jobs_that_get_no_turn_come_back_one_after_another_however_many_there_are() {
        let handlers = taking_turns(2, &Arc::new(Sleeps));
        let mut running = JoinSet::new();
        for _ in 0..2 {
            let handlers = handlers.clone();
            running.spawn(async move { take_a_turn(&handlers, SLOW).await });
        }
        tokio::task::yield_now().await;
        let put_off = async || {
            let refused = take_a_turn(&handlers, SLOW).await.unwrap_err();
            assert_eq!(refused.code(), "job.no_turn");
            refused.retry_after().expect("later")
        };

        let mut waits = Vec::new();
        for _ in 0..1_000 {
            waits.push(put_off().await.as_millis());
        }
        let a_hundred_a_second: Vec<_> = (0..1_000).map(|place| 1_000 + 10 * place).collect();
        assert_eq!(waits, a_hundred_a_second);

        tokio::time::advance(Duration::from_secs(5)).await;
        let behind_them = put_off().await;
        assert_eq!(behind_them, Duration::from_secs(6));
        tokio::time::advance(Duration::from_secs(30)).await;
        let once_all_are_back = put_off().await;
        assert_eq!(once_all_are_back, SHORTEST_PUT_OFF);
    }

    /// However many of the jobs that take turns are due, and however long
    /// each runs, as emails do while the mail server is slow, other jobs
    /// have slots left.
    #[tokio::test(start_paused = true)]
    async fn a_backlog_of_jobs_that_take_turns_does_not_hold_up_other_jobs() {
        let _traced = traced();
        let mut setup = setup();
        let other = Arc::new(Counted::default());
        setup.handlers = Handlers::default();
        setup
            .handlers
            .add_at_most(
                NonZeroU32::MIN,
                [(WORKS, Arc::new(Sleeps) as Arc<dyn JobHandler>)],
            )
            .unwrap();
        setup
            .handlers
            .add([(OTHER, other.clone() as Arc<dyn JobHandler>)])
            .unwrap();
        for _ in 0..100 {
            setup.enqueue(WORKS).await;
        }
        setup.enqueue(OTHER).await;
        let (stop, stopped) = watch::channel(false);
        let started = tokio::time::Instant::now();
        let running = tokio::spawn(setup.worker(4).run(stopped));

        while other.done.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        let took = started.elapsed();
        assert!(took < SHORTEST_PUT_OFF, "it waited {took:?} behind them");
        stop.send_replace(true);
        running.await.unwrap();
    }

    /// Nor do jobs that go back to the queue while it takes none, as
    /// RabbitMQ does not while it is short of memory or disk.
    #[tokio::test(start_paused = true)]
    async fn a_queue_slow_to_take_jobs_back_does_not_hold_up_other_jobs() {
        const BACKLOG: usize = 5;
        let ways: [(Arc<dyn JobHandler>, &str); 2] =
            [(Arc::new(NotYet), "put_off"), (Arc::new(Fails), "retried")];
        for (goes_back, outcome) in ways {
            let (spans, _traced) = traced();
            // How many are back in the queue.
            let back = || {
                let ended = outcomes(&spans);
                ended.iter().filter(|ended| *ended == outcome).count()
            };
            let queue = Failing::holding_pushes();
            let mut setup = setup_with(queue.clone());
            let other = Arc::new(Counted::default());
            setup.handlers = Handlers::default();
            setup
                .handlers
                .add([
                    (WORKS, goes_back),
                    (OTHER, other.clone() as Arc<dyn JobHandler>),
                ])
                .unwrap();
            // The queue takes these jobs, and then nothing more.
            queue.pushes.add_permits(BACKLOG + 1);
            for _ in 0..BACKLOG {
                setup.enqueue(WORKS).await;
            }
            setup.enqueue(OTHER).await;
            let (stop, stopped) = watch::channel(false);
            let running = tokio::spawn(setup.worker(1).run(stopped));

            tokio::time::sleep(Duration::from_secs(10)).await;

            assert_eq!(other.done.load(Ordering::SeqCst), 1, "{outcome}: held up");
            assert_eq!(back(), 0, "the queue took none back yet");
            queue.pushes.add_permits(BACKLOG);
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert_eq!(back(), BACKLOG, "each goes back in the end");
            stop.send_replace(true);
            running.await.unwrap();
        }
    }

    /// An email waits in the outbox too after a try that failed, whichever
    /// of its jobs comes (ADR 0103): never longer than the job that tried it
    /// waits, or that job would be put off once more after each try.
    #[test]
    fn an_email_is_due_again_by_when_its_job_comes_back() {
        let now = SystemClock.now();
        let mut email = Notification::new(
            Message::Email(Email::new(
                EmailAddress::parse("ada@example.com").unwrap(),
                Subject::parse("Hello").unwrap(),
                "Hi",
            )),
            now,
        );

        for tries in 1..SEND_EMAIL.max_attempts() {
            assert!(email.start_try());
            email.record_failure(&DeliveryError::temporary("busy"), now);

            let email_waits = email.next_attempt_at() - now;
            for _ in 0..100 {
                let job_waits = retry_delay(JobId::generate(), tries);
                assert!(
                    email_waits <= job_waits && job_waits <= email_waits * 2,
                    "after {tries} tries, {email_waits} and {job_waits}"
                );
            }
        }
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
                Arc::new(InMemorySchedules::default()),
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
        TracedJobs::new(&newer, REQUEST_TIMEOUT)
            .enqueue(NewJob::new(NEW, &()).unwrap())
            .await
            .unwrap();

        assert_eq!(older.run_due().await, [], "left for a newer worker");
        let later = now + TimeDelta::seconds(15);
        let (newer, newer_worker) = release(&[WORKS, NEW], newer_ran.clone(), later);
        assert_eq!(newer_worker.run_due().await, [NEW]);

        assert_eq!(older_ran.done.load(Ordering::SeqCst), 0);
        assert_eq!(newer_ran.done.load(Ordering::SeqCst), 1);
        let dead = newer
            .list_dead_jobs
            .execute(&Actor::system(), None, PageRequest::default())
            .await
            .unwrap();
        assert!(dead.items().is_empty(), "{dead:?}");
    }

    /// Notes whom each of its jobs works for: by what the job says, and by
    /// whose rows it would read.
    #[derive(Default)]
    struct NotesForWhom(Mutex<Vec<(Option<TenantId>, Option<Whom>)>>);

    #[async_trait]
    impl JobHandler for NotesForWhom {
        async fn handle(&self, job: &Job) -> Result<(), AppError> {
            self.0.lock().unwrap().push((job.tenant(), works_for()));
            Ok(())
        }
    }

    impl NotesForWhom {
        /// What runs the `WORKS` jobs of `setup`, from now on.
        fn of(setup: &mut Setup) -> Arc<Self> {
            let notes = Arc::new(Self::default());
            setup.handlers = Handlers::default();
            let handler = notes.clone() as Arc<dyn JobHandler>;
            setup.handlers.add([(WORKS, handler)]).unwrap();
            notes
        }

        /// What it noted since it was last asked.
        fn taken(&self) -> Vec<(Option<TenantId>, Option<Whom>)> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    #[tokio::test]
    async fn a_job_works_for_whom_the_work_that_queued_it_does() {
        let _traced = traced();
        let mut setup = setup();
        let notes = NotesForWhom::of(&mut setup);
        setup.handlers.with_tenants();
        let port = setup.port();
        let acme = TenantId::generate();
        let job = || NewJob::new(WORKS, &()).unwrap();
        let worked_for = async || {
            assert_eq!(setup.worker(1).run_due().await, [WORKS]);
            notes.taken()
        };
        let of_acme = [(Some(acme), Some(Whom::Tenant(acme)))];
        let of_the_deployment = [(None, Some(Whom::Deployment))];

        // A tenant's request, which may name its tenant.
        for job in [job(), job().in_tenant(acme)] {
            working_for(acme, port.enqueue(job)).await.unwrap();
            assert_eq!(worked_for().await, of_acme);
        }
        // One that does not wait for the queue.
        working_for(acme, async {
            port.enqueue_without_waiting(job(), Box::new(|err| panic!("{err}")));
        })
        .await;
        port.settled().await;
        assert_eq!(worked_for().await, of_acme);
        // The server itself, which may queue a job for any tenant.
        let of_its_own = working_for(Whom::Deployment, port.enqueue(job()));
        of_its_own.await.unwrap();
        assert_eq!(worked_for().await, of_the_deployment);
        let for_acme = working_for(Whom::Deployment, port.enqueue(job().in_tenant(acme)));
        for_acme.await.unwrap();
        assert_eq!(worked_for().await, of_acme);
        // And a task in which nobody has said for whom.
        port.enqueue(job()).await.unwrap();
        assert_eq!(worked_for().await, of_the_deployment);
    }

    #[tokio::test]
    async fn work_for_one_tenant_queues_no_job_for_another() {
        let _traced = traced();
        let mut setup = setup();
        let notes = NotesForWhom::of(&mut setup);
        setup.handlers.with_tenants();
        let port = setup.port();
        let [acme, globex] = [TenantId::generate(), TenantId::generate()];
        let for_globex = || NewJob::new(WORKS, &()).unwrap().in_tenant(globex);

        let without_waiting = Arc::new(Mutex::new(None));
        let waiting = working_for(acme, async {
            let refused = without_waiting.clone();
            let failed = move |err| *refused.lock().unwrap() = Some(err);
            port.enqueue_without_waiting(for_globex(), Box::new(failed));
            port.enqueue(for_globex()).await
        });
        let waited = waiting.await;
        port.settled().await;

        for refused in [waited.err(), without_waiting.lock().unwrap().take()] {
            let refused = refused.expect("refused");
            assert_eq!(refused.kind(), ErrorKind::Internal);
            let source = refused.source().unwrap().to_string();
            assert!(source.contains("tests:Works"), "{source}");
        }
        assert_eq!(setup.worker(1).run_due().await, []);
        assert_eq!(notes.taken(), []);
    }

    /// As while servers restart one after another to turn tenants on: one
    /// that has none would find nothing of the tenant's, and call its job
    /// done.
    #[tokio::test]
    async fn a_worker_without_tenants_leaves_a_tenants_job_to_one_that_has_them() {
        let _traced = traced();
        let queue = Arc::new(InMemoryJobQueue::default());
        let now = SystemClock.now();
        let mut without = setup_at(queue.clone(), Arc::new(FixedClock(now)));
        let mut with = setup_at(queue, Arc::new(FixedClock(now + TimeDelta::seconds(15))));
        let notes = NotesForWhom::of(&mut without);
        let notes_with = NotesForWhom::of(&mut with);
        with.handlers.with_tenants();
        let acme = TenantId::generate();
        let job = || NewJob::new(WORKS, &()).unwrap();
        without.port().enqueue(job()).await.unwrap();
        let for_acme = job().in_tenant(acme);
        without.port().enqueue(for_acme).await.unwrap();

        assert_eq!(without.worker(4).run_due().await, [WORKS, WORKS]);
        assert_eq!(notes.taken(), [(None, Some(Whom::Deployment))]);
        assert_eq!(without.dead().await, [], "it waits");

        assert_eq!(with.worker(4).run_due().await, [WORKS]);
        assert_eq!(notes_with.taken(), [(Some(acme), Some(Whom::Tenant(acme)))]);
    }

    #[tokio::test]
    async fn a_try_that_panics_or_runs_too_long_fails() {
        let _traced = traced();
        let setup = setup();
        setup.enqueue(SLOW).await;
        setup.enqueue(PANICS).await;

        assert_eq!(setup.worker(4).run_due().await.len(), 2);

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

    /// A queue can hold two, as when an admin asks for one while another waits.
    #[tokio::test]
    async fn of_two_jobs_of_a_schedule_that_are_due_one_runs_while_the_other_waits() {
        let (spans, _traced) = traced();
        let setup = setup();
        for _ in 0..2 {
            let run = ScheduledRun {
                time: SystemClock.now(),
            };
            let job = NewJob::new(SWEEP, &run).unwrap();
            setup.port().enqueue(job).await.unwrap();
        }

        assert_eq!(setup.worker(4).run_due().await, [SWEEP, SWEEP]);

        assert_eq!(setup.counted.done.load(Ordering::SeqCst), 1);
        let mut outcomes = outcomes(&spans);
        outcomes.sort();
        assert_eq!(outcomes, ["done", "put_off"]);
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

    /// A job sends each email, so this is also what becomes of the email
    /// whose send is under way.
    #[tokio::test]
    async fn told_to_stop_it_ends_the_job_in_hand_and_claims_no_other() {
        let _traced = traced();
        let setup = setup();
        setup.enqueue(WORKS).await;
        setup.enqueue(WORKS).await;
        let handler = Arc::new(WaitsToEnd::default());
        let mut handlers = Handlers::default();
        handlers
            .add([(WORKS, handler.clone() as Arc<dyn JobHandler>)])
            .unwrap();
        let worker = Worker::new(&setup.jobs, handlers, NonZeroU32::MIN);
        let (stop, stopped) = watch::channel(false);
        let mut running = tokio::spawn(worker.run(stopped));
        let limit = Duration::from_secs(10);
        tokio::time::timeout(limit, handler.started.notified())
            .await
            .expect("the first job runs");

        stop.send_replace(true);
        tokio::time::timeout(Duration::from_millis(50), &mut running)
            .await
            .expect_err("it waits for the job in hand");
        handler.go.notify_one();
        tokio::time::timeout(limit, running)
            .await
            .expect("the worker stopped")
            .unwrap();

        assert_eq!(handler.ended.load(Ordering::SeqCst), 1);
        let left = setup.worker(4).run_due().await;
        assert_eq!(left, [WORKS], "the job it never claimed, and no other");
    }

    /// Else how the try ended would be lost, though the queue only takes
    /// longer than the job's slot waits for it.
    #[tokio::test(start_paused = true)]
    async fn told_to_stop_it_waits_until_the_queue_has_taken_each_job_back() {
        let (spans, _traced) = traced();
        let queue = Failing::holding_pushes();
        let mut setup = setup_with(queue.clone());
        setup.handlers = Handlers::default();
        setup
            .handlers
            .add([(WORKS, Arc::new(Fails) as Arc<dyn JobHandler>)])
            .unwrap();
        // The queue takes the job, and then not back.
        queue.pushes.add_permits(1);
        setup.enqueue(WORKS).await;
        let (stop, stopped) = watch::channel(false);
        let mut running = tokio::spawn(setup.worker(1).run(stopped));
        let limit = Duration::from_secs(10);
        tokio::time::sleep(limit).await;

        stop.send_replace(true);
        tokio::time::timeout(limit, &mut running)
            .await
            .expect_err("it waits for the queue");
        assert_eq!(outcomes(&spans), [""; 0]);
        queue.pushes.add_permits(1);
        tokio::time::timeout(limit, running)
            .await
            .expect("the worker stopped")
            .unwrap();

        assert_eq!(outcomes(&spans), ["retried"]);
    }

    #[tokio::test(start_paused = true)]
    async fn running_what_is_due_ends_once_each_job_is_back_in_the_queue() {
        let (spans, _traced) = traced();
        let queue = Failing::holding_pushes();
        let mut setup = setup_with(queue.clone());
        setup.handlers = Handlers::default();
        setup
            .handlers
            .add([(WORKS, Arc::new(NotYet) as Arc<dyn JobHandler>)])
            .unwrap();
        queue.pushes.add_permits(1);
        setup.enqueue(WORKS).await;
        let slow = async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            queue.pushes.add_permits(1);
        };

        let worker = setup.worker(1);
        let (ran, ()) = tokio::join!(worker.run_due(), slow);

        assert_eq!(ran, [WORKS]);
        assert_eq!(outcomes(&spans), ["put_off"]);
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
    /// does not answer does, and for taking a job, new or back from a
    /// worker, which waits for a permit.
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

        /// Fails nothing, and takes no job, new or back from a worker, until
        /// the test gives a permit, as a broker that blocks those who publish
        /// does.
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
            self.pushes.acquire().await.unwrap().forget();
            self.queue.retry(job, run_at, error).await
        }

        async fn pass_over(
            &self,
            job: &ClaimedJob,
            run_at: Timestamp,
            since: Option<Timestamp>,
        ) -> Result<(), AppError> {
            self.check("pass_over")?;
            self.pushes.acquire().await.unwrap().forget();
            self.queue.pass_over(job, run_at, since).await
        }

        async fn backlog(&self, now: Timestamp) -> Result<Backlog, AppError> {
            self.check("backlog")?;
            self.queue.backlog(now).await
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
        let queue = Failing::holding_pushes();
        let setup = setup_with(queue.clone());
        let jobs = setup.port();
        let unique = NewJob::new(WORKS, &()).unwrap().unique_by("reports/1");
        // One more while a task of its own queues the job.
        let idle = Arc::strong_count(&queue);
        let started = tokio::time::Instant::now();

        let err = jobs.enqueue(unique).await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Internal);
        assert_eq!(started.elapsed(), ENQUEUE_TIMEOUT, "as for any job");
        tokio::time::sleep_until(started + Duration::from_secs(59)).await;
        assert_eq!(Arc::strong_count(&queue), idle + 1, "it goes on");
        tokio::time::sleep_until(started + Duration::from_secs(61)).await;
        assert_eq!(Arc::strong_count(&queue), idle, "as long as it may");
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

    /// As when RabbitMQ is short of memory or disk: no request times out
    /// what a shell runs.
    #[tokio::test(start_paused = true)]
    async fn a_retry_from_a_shell_gives_up_when_a_request_would_and_leaves_the_job_dead() {
        let _traced = traced();
        let queue = Failing::holding_pushes();
        let setup = setup_with(queue.clone());
        queue.pushes.add_permits(1);
        let job = NewJob::new(SLOW, &()).unwrap();
        let id = setup.port().enqueue(job).await.unwrap();
        setup.worker(1).run_due().await;
        let retry = DeadJobs::Retry(id);
        let started = tokio::time::Instant::now();

        let run = retry.run(&setup.jobs, REQUEST_TIMEOUT);
        let failed = tokio::time::timeout(REQUEST_TIMEOUT * 2, run)
            .await
            .expect("it gives up")
            .unwrap_err();

        assert_eq!(started.elapsed(), REQUEST_TIMEOUT);
        assert_eq!(failed.code(), "request.timeout");
        assert_eq!(setup.dead().await.len(), 1, "it can be retried again");

        queue.pushes.add_permits(1);
        retry.run(&setup.jobs, REQUEST_TIMEOUT).await.unwrap();
        assert!(setup.dead().await.is_empty(), "the queue took it");
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_waits_only_so_long_for_the_queue_which_may_take_the_job_after_that() {
        let half_of_its_request = Duration::from_millis(2_500);
        for (request_timeout, waits) in [
            (REQUEST_TIMEOUT, ENQUEUE_TIMEOUT),
            (Duration::from_secs(5), half_of_its_request),
        ] {
            let queue = Failing::holding_pushes();
            let setup = setup_with(queue.clone());
            let jobs = TracedJobs::new(&setup.jobs, request_timeout);
            let started = tokio::time::Instant::now();

            let failed = jobs
                .enqueue(NewJob::new(WORKS, &()).unwrap())
                .await
                .unwrap_err();

            assert_eq!(started.elapsed(), waits);
            assert_eq!(failed.kind(), ErrorKind::Internal);
            assert!(platform::busy::is_busy(&failed), "it gets a 503");
            assert_eq!(
                failed.source().unwrap().to_string(),
                format!("the job queue did not answer within {waits:?}")
            );
            // As once the connection to the broker is open at last.
            queue.pushes.add_permits(1);
            tokio::time::sleep(Duration::from_millis(1)).await;
            assert_eq!(setup.worker(1).run_due().await, [WORKS]);
        }
    }

    /// What a module takes from another system, whose job does [`WORKS`].
    const NEWS: IncomingWebhook = IncomingWebhook::new(
        Feature::new("tests:News", "Hears from another system."),
        Check::GitHub,
        |_| NewJob::new(WORKS, &()).map(Some),
    );

    /// Queues the job of the delivery `name`.
    async fn deliver(jobs: &TracedJobs, name: &str) -> Result<bool, AppError> {
        let job = NewJob::new(WORKS, &()).unwrap();
        jobs.queue_once(WebhookDelivery::new(&NEWS, name), job)
            .await
    }

    /// A sender is nobody's, so that its request works for the deployment.
    #[tokio::test]
    async fn the_job_of_a_delivery_works_for_the_deployment_or_for_the_tenant_it_names() {
        let _traced = traced();
        let mut setup = setup();
        let notes = NotesForWhom::of(&mut setup);
        setup.handlers.with_tenants();
        let port = setup.port();
        let [acme, globex] = [TenantId::generate(), TenantId::generate()];
        let job = || NewJob::new(WORKS, &()).unwrap();
        let takes = async |whom: Whom, name: &str, job: NewJob| {
            let delivery = WebhookDelivery::new(&NEWS, name);
            working_for(whom, port.queue_once(delivery, job)).await
        };
        let worked_for = async || {
            assert_eq!(setup.worker(1).run_due().await, [WORKS]);
            notes.taken()
        };
        let of_acme = [(Some(acme), Some(Whom::Tenant(acme)))];

        assert!(takes(Whom::Deployment, "msg_1", job()).await.unwrap());
        assert_eq!(worked_for().await, [(None, Some(Whom::Deployment))]);
        let names_acme = takes(Whom::Deployment, "msg_2", job().in_tenant(acme)).await;
        assert!(names_acme.unwrap());
        assert_eq!(worked_for().await, of_acme);

        // One that signs in as somebody in a tenant works for that tenant.
        let for_another = takes(acme.into(), "msg_3", job().in_tenant(globex)).await;
        assert_eq!(for_another.unwrap_err().kind(), ErrorKind::Internal);
        assert!(takes(acme.into(), "msg_3", job()).await.unwrap(), "free");
        assert_eq!(worked_for().await, of_acme);
    }

    #[tokio::test]
    async fn the_job_of_a_delivery_is_queued_once_with_the_trace_of_its_request() {
        let _traced = traced();
        let setup = setup();
        let jobs = setup.port();
        let request = tracing::info_span!("request");
        telemetry::continue_trace(&request, |name| {
            (name == "traceparent").then_some(TRACEPARENT)
        });

        let first = deliver(&jobs, "msg_1").instrument(request).await;
        let again = deliver(&jobs, "msg_1").await;
        let another = deliver(&jobs, "msg_2").await;

        assert!(first.unwrap() && another.unwrap());
        assert!(!again.unwrap());
        let claims = setup.jobs.claim_jobs.execute(10).await.unwrap();
        let traces = claims.iter().filter_map(|claim| claim.trace());
        let its = traces.filter(|trace| trace.contains("0af7651916cd43dd8448eb211c80319c"));
        assert_eq!((claims.len(), its.count()), (2, 1));
    }

    /// As when RabbitMQ is short of memory or disk. A sender that gets a 200
    /// for its second try never sends the news again, so it may get one only
    /// once the job is in the queue.
    #[tokio::test(start_paused = true)]
    async fn a_delivery_counts_as_taken_only_once_the_queue_has_its_job() {
        let _traced = traced();
        let queue = Failing::holding_pushes();
        let setup = setup_with(queue.clone());
        let jobs = setup.port();
        let started = tokio::time::Instant::now();

        let first = deliver(&jobs, "msg_1").await.unwrap_err();
        assert_eq!(started.elapsed(), ENQUEUE_TIMEOUT);
        let again = deliver(&jobs, "msg_1").await.unwrap_err();
        assert!(started.elapsed() <= ENQUEUE_TIMEOUT * 2);

        for failed in [first, again] {
            assert_eq!(failed.kind(), ErrorKind::Internal);
        }
        queue.pushes.add_permits(1);
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(!deliver(&jobs, "msg_1").await.unwrap(), "the first's is in");
        assert_eq!(setup.worker(1).run_due().await, [WORKS]);
    }

    /// The time that tokio has, which a test that stops its clock moves.
    struct TokioClock(tokio::time::Instant);

    impl Clock for TokioClock {
        fn now(&self) -> Timestamp {
            let start: Timestamp = "2026-12-31T10:00:00Z".parse().unwrap();
            start + TimeDelta::from_std(self.0.elapsed()).unwrap()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_delivery_that_the_queue_never_took_is_free_for_the_senders_next_try() {
        let _traced = traced();
        let queue = Failing::holding_pushes();
        let clock = Arc::new(TokioClock(tokio::time::Instant::now()));
        let setup = setup_at(queue.clone(), clock);
        let jobs = setup.port();
        deliver(&jobs, "msg_1").await.unwrap_err();

        tokio::time::sleep(QUEUING_HOLD.to_std().unwrap()).await;
        queue.pushes.add_permits(1);

        assert!(deliver(&jobs, "msg_1").await.unwrap());
        assert_eq!(setup.worker(1).run_due().await, [WORKS]);
    }

    /// Queues a job without waiting. Returns the errors that this gives,
    /// as they come.
    fn queue_without_waiting(jobs: &TracedJobs) -> Arc<Mutex<Vec<String>>> {
        let errors = Arc::new(Mutex::new(Vec::new()));
        let failed = {
            let errors = errors.clone();
            move |err: AppError| {
                let source = err.source().unwrap().to_string();
                errors.lock().unwrap().push(source);
            }
        };
        jobs.enqueue_without_waiting(NewJob::new(WORKS, &()).unwrap(), Box::new(failed));
        errors
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_that_nobody_waits_for_is_queued_once_the_queue_takes_it() {
        let _traced = traced();
        let queue = Failing::holding_pushes();
        let setup = setup_with(queue.clone());

        let errors = queue_without_waiting(&setup.port());

        tokio::time::sleep(Duration::from_secs(59)).await;
        assert_eq!(setup.worker(1).run_due().await, [], "not yet");
        queue.pushes.add_permits(1);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(setup.worker(1).run_due().await, [WORKS]);
        assert_eq!(*errors.lock().unwrap(), [""; 0]);
    }

    #[tokio::test(start_paused = true)]
    async fn whoever_queues_a_job_without_waiting_learns_that_it_failed() {
        for (queue, after, error) in [
            (Failing::on("push"), 0, "the queue did not answer"),
            (
                Failing::holding_pushes(),
                60,
                "the job queue did not answer within 60s",
            ),
        ] {
            let errors = queue_without_waiting(&setup_with(queue).port());
            assert_eq!(*errors.lock().unwrap(), [""; 0], "it did not wait");

            tokio::time::sleep(Duration::from_secs(after)).await;
            tokio::time::sleep(Duration::from_millis(1)).await;

            assert_eq!(*errors.lock().unwrap(), [error]);
        }
    }

    /// As `serve` and `work` do before they end.
    #[tokio::test(start_paused = true)]
    async fn stopping_waits_for_the_jobs_being_queued_but_no_longer_than_a_caller() {
        let _traced = traced();
        let queue = Failing::holding_pushes();
        let setup = setup_with(queue.clone());
        let jobs = setup.port();
        queue_without_waiting(&jobs);

        let started = tokio::time::Instant::now();
        jobs.settled().await;
        assert_eq!(started.elapsed(), ENQUEUE_TIMEOUT, "it takes none");

        let a_second = Duration::from_secs(1);
        let started = tokio::time::Instant::now();
        let answers = async {
            tokio::time::sleep(a_second).await;
            queue.pushes.add_permits(1);
        };
        tokio::join!(jobs.settled(), answers);
        assert_eq!(started.elapsed(), a_second, "it took the job");
        assert_eq!(setup.worker(1).run_due().await, [WORKS]);
    }

    #[tokio::test]
    async fn a_claim_that_fails_is_logged_with_its_cause_as_the_error() {
        let traced = TracedErrors::start();
        let setup = setup_with(Failing::on("claim"));

        assert_eq!(setup.worker(2).run_due().await, []);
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

        assert_eq!(setup.worker(2).run_due().await, [WORKS]);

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
    async fn a_job_that_cannot_be_put_off_is_not_reported_as_an_error() {
        let traced = TracedErrors::start();
        let mut setup = setup_with(Failing::on("pass_over"));
        setup.handlers = Handlers::default();
        setup
            .handlers
            .add([(WORKS, Arc::new(NotYet) as Arc<dyn JobHandler>)])
            .unwrap();
        setup.enqueue(WORKS).await;

        assert_eq!(setup.worker(1).run_due().await, [WORKS]);

        let events = traced.events();
        assert!(events.is_empty(), "{events:?}");
    }

    #[tokio::test]
    async fn each_try_is_a_trace_of_its_own_that_links_to_the_one_that_queued_it() {
        for waits in [true, false] {
            let (spans, _traced) = traced();
            let setup = setup();

            let request = tracing::info_span!("request");
            telemetry::continue_trace(&request, |name| {
                (name == "traceparent").then_some(TRACEPARENT)
            });
            if waits {
                setup.enqueue(WORKS).instrument(request).await;
            } else {
                // The request has ended by the time the job is queued.
                let jobs = setup.port();
                request.in_scope(|| queue_without_waiting(&jobs));
                drop(request);
                jobs.settled().await;
            }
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
    }

    #[tokio::test]
    async fn a_job_put_off_is_no_failure_in_its_trace() {
        let (spans, _traced) = traced();
        let mut setup = setup();
        setup.handlers = Handlers::default();
        setup
            .handlers
            .add([(WORKS, Arc::new(NotYet) as Arc<dyn JobHandler>)])
            .unwrap();
        setup.enqueue(WORKS).await;

        assert_eq!(setup.worker(1).run_due().await, [WORKS]);

        let no_failure = (Status::Unset, vec!["put_off".to_owned()]);
        assert_eq!(traces(&spans), [no_failure], "and no error's code");
        assert!(setup.dead().await.is_empty());
    }

    #[tokio::test]
    async fn a_job_left_for_another_worker_fails_in_its_trace_only_once_it_dies() {
        let (spans, _traced) = traced();
        let queue = Arc::new(InMemoryJobQueue::default());
        let mut setup = setup_with(queue.clone());
        setup.handlers = Handlers::default();
        setup
            .handlers
            .add([(WORKS, Arc::new(ForAnother) as Arc<dyn JobHandler>)])
            .unwrap();
        setup.enqueue(WORKS).await;
        assert_eq!(setup.worker(1).run_due().await, [WORKS]);

        // As if that had been a day ago.
        let now = SystemClock.now();
        let due = now + TimeDelta::minutes(1);
        let left = queue.claim(due, due, 1).await.unwrap();
        let since = Some(now - TimeDelta::days(1));
        queue.pass_over(&left[0], now, since).await.unwrap();
        assert_eq!(setup.worker(1).run_due().await, [WORKS]);

        let says = |says: &[&str]| says.iter().map(ToString::to_string).collect();
        assert_eq!(
            traces(&spans),
            [
                (Status::Unset, says(&["put_off"])),
                (Status::error(""), says(&["dead", MODULE_OFF])),
            ]
        );
        assert_eq!(setup.dead().await.len(), 1);
    }

    /// A caller may send anything in `baggage`, and nothing would read it
    /// when the job runs.
    #[tokio::test]
    async fn a_job_keeps_the_trace_that_queued_it_and_not_its_callers_baggage() {
        let _traced = traced();
        let queue = Arc::new(InMemoryJobQueue::default());
        let setup = setup_with(queue.clone());

        let request = tracing::info_span!("request");
        telemetry::continue_trace(&request, |name| match name {
            "traceparent" => Some(TRACEPARENT),
            "tracestate" => Some("vendor=1"),
            "baggage" => Some("k=v"),
            _ => None,
        });
        let context = request.context();
        assert!(context.baggage().get("k").is_some(), "the request has it");
        setup.enqueue(WORKS).instrument(request).await;

        let now = SystemClock.now();
        let claimed = queue.claim(now, now + TimeDelta::minutes(1), 1).await;
        let trace = claimed.unwrap()[0].job().trace().unwrap().to_owned();
        let kept: BTreeMap<String, String> = serde_json::from_str(&trace).unwrap();
        let names: Vec<_> = kept.keys().collect();
        assert_eq!(names, ["traceparent", "tracestate"]);
        assert!(
            kept["traceparent"].starts_with("00-0af7651916cd43dd8448eb211c80319c-"),
            "{trace}"
        );
        assert_eq!(kept["tracestate"], "vendor=1");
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
