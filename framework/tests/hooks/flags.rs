//! An optional part of a module, behind a feature that stays (ADR 0171).
//! What it does waits in a queue, and asks for the feature again at its turn.

use std::{
    io,
    num::NonZeroU32,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
};

use async_trait::async_trait;
use axum::{
    extract::State,
    http::{Method, StatusCode},
};
use framework::{Host, Manifest, Module, NoFields, Off, Parts, Worker};
use kernel::{
    Actor, AppError, Clock as _, Feature, FeatureFlags, Job, JobHandler, JobKind, Jobs, NewJob,
    SystemClock, TimeDelta, testing::TracedErrors,
};
use serde_json::json;
use utoipa_axum::{router::OpenApiRouter, routes};
use web::ApiResult;

use crate::app::{Running, User, a_program, start, start_without};

/// The system rings, so it is for everyone or for no one.
const RINGING: Feature = Feature::new("door:Ringing", "Ring the bell when someone comes in.")
    .lasting()
    .all_or_nothing();

const RING: JobKind = JobKind::new("door:Ring");

/// The module that lets people in.
#[derive(Default)]
struct Door {
    /// How often its bell rang: the test listens.
    rung: Arc<AtomicU32>,
}

impl Module for Door {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("door").features(&[RINGING]).jobs(&[RING])
    }

    async fn build(&self, host: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let bell = Arc::new(Bell {
            rung: self.rung.clone(),
            features: host.features,
            jobs: host.jobs,
        });
        let routes = OpenApiRouter::new()
            .routes(routes!(come_in))
            .with_state(bell.clone());
        let parts = Parts::new(routes, NoFields(), NoFields());
        // One ring at a time.
        let handlers = [(RING, bell as Arc<dyn JobHandler>)];
        Ok(parts.job_handlers_at_most(NonZeroU32::MIN, handlers))
    }
}

struct Bell {
    rung: Arc<AtomicU32>,
    features: Arc<dyn FeatureFlags>,
    jobs: Arc<dyn Jobs>,
}

/// Lets someone in, whether the bell rings or not.
#[utoipa::path(
    post,
    path = "/api/v1/door",
    tag = "door",
    responses((status = NO_CONTENT, description = "Come in."))
)]
async fn come_in(State(bell): State<Arc<Bell>>) -> ApiResult<StatusCode> {
    if bell.features.may_be_on(&Actor::system(), RINGING).await {
        bell.jobs.enqueue(NewJob::new(RING, &())?).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[async_trait]
impl JobHandler for Bell {
    async fn handle(&self, _: &Job) -> Result<(), AppError> {
        // As one waits that reads the rollout in Postgres.
        tokio::task::yield_now().await;
        if !self.features.still_on(&Actor::system(), RINGING).await? {
            return Ok(());
        }
        self.rung.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

async fn someone_comes_in(app: &Running) {
    let answer = app.send(Method::POST, "/api/v1/door", None, None).await;
    assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
}

/// Turns the bell on or off.
async fn turn(app: &Running, admin: &User, on: bool) {
    let feature = "/api/v1/features/door:Ringing";
    let everyone = Some(json!({ "everyone": on }));
    let set = app.send(Method::PUT, feature, Some(admin), everyone).await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
}

/// The lines that this thread logs.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl io::Write for Log {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let mut lines = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        lines.extend_from_slice(line);
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn work_behind_a_feature_is_queued_while_it_is_on_and_dropped_once_it_is_off() {
    let door = Door::default();
    let rung = door.rung.clone();
    let rung = || rung.load(Ordering::SeqCst);
    let app = start(&a_program().module(door).build()).await;
    let admin = app.admin().await;

    someone_comes_in(&app).await;
    turn(&app, &admin, true).await;
    app.run_jobs().await;
    assert_eq!(rung(), 0, "nothing was queued while it was off");
    someone_comes_in(&app).await;
    app.run_jobs().await;
    assert_eq!(rung(), 1);

    someone_comes_in(&app).await;
    turn(&app, &admin, false).await;
    // The test binary's own subscriber first, as in `framework`'s `logged`.
    drop(TracedErrors::start());
    let log = Log::default();
    let lines = log.clone();
    let subscriber = tracing_subscriber::fmt().with_writer(move || lines.clone());
    let listening = tracing::subscriber::set_default(subscriber.finish());
    app.run_jobs().await;
    drop(listening);
    let lines = log.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let lines = String::from_utf8_lossy(&lines);
    let dropped = "the feature is off by the turn of this work, which is dropped";
    assert!(lines.contains(dropped), "{lines}");
    assert!(lines.contains("door:Ringing"), "{lines}");
    let dead = app.get("/api/v1/jobs/dead", Some(&admin)).await.body;
    assert_eq!(dead["items"], json!([]));

    // Turned on again, the feature does not bring it back.
    turn(&app, &admin, true).await;
    for _ in 0..RING.max_attempts() {
        app.run_jobs().await;
        app.advance(TimeDelta::hours(3));
    }
    assert_eq!(rung(), 1);
}

/// As while servers restart one after another, to turn the module on again.
/// One job waited two days for its time, and the other was just queued.
#[tokio::test]
async fn a_worker_that_has_the_module_off_leaves_its_work_to_one_that_has_it_on() {
    let door = Door::default();
    let rung = door.rung.clone();
    let rung = || rung.load(Ordering::SeqCst);
    let program = a_program().module(door).build();
    let restarted = start(&program).await;
    let not_yet = start_without(&program, "door", Off::RanBefore).await;
    let admin = restarted.admin().await;
    turn(&restarted, &admin, true).await;
    let wait = TimeDelta::days(2);
    let later = NewJob::new(RING, &()).unwrap().at(SystemClock.now() + wait);
    restarted.enqueue(later).await;
    restarted.run_jobs().await;
    restarted.advance(wait);
    someone_comes_in(&restarted).await;

    // Both take jobs from one queue, and the wrong one is first.
    let handlers = not_yet.modules.job_handlers.clone();
    let two = NonZeroU32::new(2).unwrap();
    let first = Worker::new(&restarted.modules.jobs, handlers, two);
    restarted.modules.queue.settled().await;
    assert_eq!(first.run_due().await, [RING, RING]);
    assert_eq!(rung(), 0);
    restarted.advance(TimeDelta::seconds(15));
    restarted.run_jobs().await;
    assert_eq!(rung(), 2);
}

/// Of this many jobs that come up together, one rings at once, four wait for
/// their turn, and the last has none.
const MORE_THAN_MAY_WAIT: u32 = 6;

/// Its jobs take turns, and not all that come up together get one: those that
/// do not wait no longer than their day for that.
#[tokio::test]
async fn work_that_waits_for_a_module_that_stays_off_dies_after_a_day() {
    let door = Door::default();
    let rung = door.rung.clone();
    let program = a_program().module(door).build();
    let app = start_without(&program, "door", Off::RanBefore).await;
    for _ in 0..MORE_THAN_MAY_WAIT {
        app.enqueue(NewJob::new(RING, &()).unwrap()).await;
    }
    let dead_after = async |hours: u32| {
        for _ in 0..12 * hours {
            app.run_jobs().await;
            app.advance(TimeDelta::minutes(5));
        }
        let dead = app.modules.jobs.count_dead_jobs.execute().await;
        dead.expect("they are in memory")
    };

    assert_eq!(dead_after(23).await, 0);
    assert_eq!(dead_after(2).await, u64::from(MORE_THAN_MAY_WAIT));
    assert_eq!(rung.load(Ordering::SeqCst), 0);
}

/// As where a server has the module on and a worker has it off, for longer
/// than a day.
#[tokio::test]
async fn a_worker_that_has_the_module_on_but_no_turn_for_a_job_starts_its_day_again() {
    let door = Door::default();
    let rung = door.rung.clone();
    let rung = || rung.load(Ordering::SeqCst);
    let program = a_program().module(door).build();
    let server = start(&program).await;
    let without = start_without(&program, "door", Off::RanBefore).await;
    let admin = server.admin().await;
    turn(&server, &admin, true).await;
    for _ in 0..MORE_THAN_MAY_WAIT {
        server.enqueue(NewJob::new(RING, &()).unwrap()).await;
    }
    // It takes the server's jobs, one after the other.
    let handlers = without.modules.job_handlers.clone();
    let worker = Worker::new(&server.modules.jobs, handlers, NonZeroU32::MIN);
    for _ in 0..MORE_THAN_MAY_WAIT {
        assert_eq!(worker.run_due().await, [RING]);
    }

    server.advance(TimeDelta::days(1));
    server.run_jobs().await;
    assert_eq!(rung(), MORE_THAN_MAY_WAIT - 1, "the last has no turn");
    server.advance(TimeDelta::seconds(15));
    assert_eq!(worker.run_due().await, [RING]);

    let dead = server.modules.jobs.count_dead_jobs.execute().await;
    assert_eq!(dead.expect("they are in memory"), 0);
    server.advance(TimeDelta::seconds(15));
    server.run_jobs().await;
    assert_eq!(rung(), MORE_THAN_MAY_WAIT);
}
