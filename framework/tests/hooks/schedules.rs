//! Jobs that a project's module runs on a schedule (ADR 0225).

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use framework::{Host, Manifest, Module, NoFields, Off, Parts, SetRollout};
use kernel::{
    AppError, Feature, Job, JobHandler, JobKind, Schedule, ScheduledRun, TimeDelta, Timestamp, When,
};
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;

use crate::app::{Running, a_program, start, start_without, try_start};

const WATERING: Feature = Feature::new("garden:Watering", "Water the garden each morning.")
    .lasting()
    .all_or_nothing();

const WATER: JobKind = JobKind::new("garden:Water");
/// It dies at its second failure.
const WEED: JobKind = JobKind::new("garden:Weed").with_max_attempts(2);

const EACH_MORNING: Schedule = Schedule::behind(WATERING, WATER, When::daily_at(6, 30));
const EACH_QUARTER: Schedule = Schedule::always(WEED, When::every_minutes(15));

/// A module whose jobs run on these schedules.
#[derive(Clone)]
struct Garden {
    schedules: &'static [Schedule],
    gardener: Arc<Gardener>,
}

/// Does the jobs, unless they are too much for it.
#[derive(Default)]
struct Gardener {
    /// Each kind that it did, with the time that it was for.
    did: Mutex<Vec<(JobKind, Timestamp)>>,
    /// The time that each of its failures was for.
    failed: Mutex<Vec<Timestamp>>,
    is_ill: Mutex<bool>,
}

impl Garden {
    fn with(schedules: &'static [Schedule]) -> Self {
        Self {
            schedules,
            gardener: Arc::default(),
        }
    }
}

impl Module for Garden {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("garden")
            .features(&[WATERING])
            .jobs(&[WATER, WEED])
            .schedules(self.schedules)
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let gardener = self.gardener.clone() as Arc<dyn JobHandler>;
        let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
        Ok(parts.job_handlers([(WATER, gardener.clone()), (WEED, gardener)]))
    }
}

#[async_trait]
impl JobHandler for Gardener {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let ScheduledRun { time } = job.payload()?;
        if *lock(&self.is_ill) {
            lock(&self.failed).push(time);
            return Err(AppError::internal("the gardener is ill"));
        }
        lock(&self.did).push((job.kind(), time));
        Ok(())
    }
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Gardener {
    /// The times that it did a job of `kind` for.
    fn did(&self, kind: JobKind) -> Vec<Timestamp> {
        let did = lock(&self.did);
        let of_it = did.iter().filter(|(did, _)| *did == kind);
        of_it.map(|(_, time)| *time).collect()
    }
}

/// Waits until a minute after 06:30, when no time of a schedule comes for a
/// while.
fn after_the_morning(app: &Running) {
    let last = EACH_MORNING.when().latest(app.now());
    app.advance(last + TimeDelta::days(1) + TimeDelta::minutes(1) - app.now());
}

/// Turns the watering on or off, as an operator does.
async fn turn(app: &Running, on: bool) {
    let rollout = json!({ "everyone": on }).to_string();
    let command = [WATERING.name().to_owned(), rollout];
    let command = SetRollout::from_args("my-library", command).expect("a command");
    let turned = command.run(&app.modules.features, Duration::from_secs(30));
    turned.await.expect("it is turned");
}

/// The kinds of the jobs that died, as an admin sees them.
async fn dead(app: &Running) -> Vec<Value> {
    let admin = app.admin().await;
    let dead = app.get("/api/v1/jobs/dead", Some(&admin)).await.body;
    let dead = dead["items"].as_array().expect("a list");
    dead.iter().map(|job| job["kind"].clone()).collect()
}

#[tokio::test]
async fn a_schedule_runs_from_when_it_is_turned_on_until_it_is_turned_off() {
    let garden = Garden::with(&[EACH_MORNING]);
    let app = start(&a_program().module(garden.clone()).build()).await;
    after_the_morning(&app);
    let mut scheduler = app.scheduler();
    let day = TimeDelta::days(1);
    assert!(scheduler.look().await.is_empty(), "its first look");
    app.advance(day);
    assert!(scheduler.look().await.is_empty(), "it is off");

    turn(&app, true).await;
    assert!(scheduler.look().await.is_empty(), "it makes up for nothing");
    app.advance(day);
    assert_eq!(scheduler.look().await, [WATER]);
    let first = EACH_MORNING.when().latest(app.now());
    assert!(scheduler.look().await.is_empty(), "that time is done");
    app.run_jobs().await;
    app.advance(day);
    assert_eq!(scheduler.look().await, [WATER]);
    app.run_jobs().await;
    assert_eq!(garden.gardener.did(WATER), [first, first + day]);

    turn(&app, false).await;
    app.advance(day);
    assert!(scheduler.look().await.is_empty(), "it is off again");
    turn(&app, true).await;
    assert!(scheduler.look().await.is_empty());
    app.advance(day);
    assert_eq!(scheduler.look().await, [WATER]);
    app.run_jobs().await;
    let did = garden.gardener.did(WATER);
    assert_eq!(did, [first, first + day, first + day * 3]);
}

/// Its handler has no word of the feature.
#[tokio::test]
async fn a_job_that_waits_as_its_schedule_is_turned_off_is_dropped_at_its_turn() {
    let garden = Garden::with(&[EACH_MORNING]);
    let app = start(&a_program().module(garden.clone()).build()).await;
    turn(&app, true).await;
    after_the_morning(&app);
    let mut scheduler = app.scheduler();
    scheduler.look().await;
    app.advance(TimeDelta::days(1));
    assert_eq!(scheduler.look().await, [WATER]);

    turn(&app, false).await;
    app.run_jobs().await;

    assert_eq!(garden.gardener.did(WATER), []);
    assert_eq!(dead(&app).await, Vec::<Value>::new());
    // It holds up nothing once the schedule is on again.
    turn(&app, true).await;
    app.run_jobs().await;
    app.advance(TimeDelta::days(1));
    assert_eq!(scheduler.look().await, [WATER]);
    app.run_jobs().await;
    assert_eq!(garden.gardener.did(WATER).len(), 1);
}

#[tokio::test]
async fn what_a_module_cannot_do_without_runs_with_no_feature() {
    let garden = Garden::with(&[EACH_MORNING, EACH_QUARTER]);
    let app = start(&a_program().module(garden.clone()).build()).await;
    after_the_morning(&app);
    let mut scheduler = app.scheduler();
    assert!(scheduler.look().await.is_empty());
    let quarter = TimeDelta::minutes(15);

    app.advance(quarter);
    assert_eq!(scheduler.look().await, [WEED]);
    // The job of the time before waits: this one is left out, and that job
    // makes up for both.
    app.advance(quarter);
    let second = EACH_QUARTER.when().latest(app.now());
    assert!(scheduler.look().await.is_empty());
    app.run_jobs().await;
    assert!(
        scheduler.look().await.is_empty(),
        "it was left out for good"
    );
    // Nobody looks for a day, and one job makes up for its 96 times.
    app.advance(TimeDelta::days(1));
    assert_eq!(scheduler.look().await, [WEED]);
    app.run_jobs().await;
    assert!(scheduler.look().await.is_empty());

    let newest = second + TimeDelta::days(1);
    assert_eq!(garden.gardener.did(WEED), [second, newest]);
}

/// A run that is tried again holds back the next. Once it has died, the next
/// begins, and of the dead ones the newest is there for an admin.
#[tokio::test]
async fn a_schedule_whose_jobs_fail_goes_on_and_keeps_one_dead_job() {
    let garden = Garden::with(&[EACH_QUARTER]);
    let app = start(&a_program().module(garden.clone()).build()).await;
    after_the_morning(&app);
    let mut scheduler = app.scheduler();
    scheduler.look().await;
    *lock(&garden.gardener.is_ill) = true;

    let mut queued = Vec::new();
    for _ in 0..3 * 60 {
        app.advance(TimeDelta::minutes(1));
        queued.extend(scheduler.look().await);
        app.run_jobs().await;
    }

    assert_eq!(queued.len(), 3 * 4, "the second try comes within minutes");
    let failed = lock(&garden.gardener.failed).clone();
    let first = failed[0];
    let twice = (0..3 * 4).flat_map(|n| [first + TimeDelta::minutes(15) * n; 2]);
    assert_eq!(failed, twice.collect::<Vec<_>>());
    assert_eq!(dead(&app).await, [WEED.name()]);

    *lock(&garden.gardener.is_ill) = false;
    app.advance(TimeDelta::minutes(15));
    assert_eq!(scheduler.look().await, [WEED]);
    app.run_jobs().await;
    assert_eq!(garden.gardener.did(WEED).len(), 1);
}

#[tokio::test]
async fn a_module_that_is_off_runs_nothing_on_a_schedule() {
    for off in [Off::NeverRan, Off::RanBefore] {
        let garden = Garden::with(&[EACH_QUARTER]);
        let program = a_program().module(garden.clone()).build();
        let app = start_without(&program, "garden", off).await;
        let mut scheduler = app.scheduler();
        assert!(scheduler.heartbeats().is_empty(), "nothing goes round");

        scheduler.look().await;
        app.advance(TimeDelta::days(1));

        assert!(scheduler.look().await.is_empty(), "{off:?}");
        app.run_jobs().await;
        assert_eq!(garden.gardener.did(WEED), []);
    }
}

#[tokio::test]
async fn a_program_refuses_a_schedule_of_what_its_module_does_not_declare() {
    const PRUNE: JobKind = JobKind::new("garden:Prune");
    const PRUNING: Feature = Feature::new("garden:Pruning", "Prune.").all_or_nothing();

    let cases: [(&'static [Schedule], &str); 3] = [
        (
            &[const { Schedule::always(PRUNE, When::every_minutes(15)) }],
            "the garden module runs garden:Prune on a schedule, and does not declare that job: \
             name it in the module's JOBS",
        ),
        (
            &[const { Schedule::behind(PRUNING, WEED, When::every_minutes(15)) }],
            "the garden module turns the schedule of garden:Weed on with garden:Pruning, and \
             does not declare that feature: name it in the module's FEATURES",
        ),
        (
            &[
                EACH_QUARTER,
                const { Schedule::always(WEED, When::daily_at(0, 0)) },
            ],
            "the garden module has two schedules of garden:Weed: a time of one would be left \
             out while a job of the other ran, so give each a kind of its own",
        ),
    ];

    for (schedules, problem) in cases {
        let program = a_program().module(Garden::with(schedules)).build();
        let refused = try_start(&program, &[]).await.err().expect("it is refused");
        assert_eq!(refused.to_string(), problem);
    }
}
