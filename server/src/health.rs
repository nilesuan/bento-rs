//! What the probes answer: `GET /health/live` and `GET /health/ready`.
//!
//! `bento serve` answers them beside the API, on `APP_PORT`. `bento work`
//! serves no API: it answers them alone, on `APP_HEALTH_PORT`, when that is
//! set, and reports there on the loops it runs, through their
//! [`Heartbeat`]s.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use platform::resources::{ResourceError, Resources};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout};

const DATABASE_PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// What the probes check. The process keeps a clone, to say when it
/// begins to stop: cloning is cheap, and every clone shares that.
#[derive(Clone, Default)]
pub struct Health(Arc<Checks>);

#[derive(Default)]
struct Checks {
    /// Every database: readiness fails while one does not answer. `None`
    /// when running fully in memory.
    resources: Option<Arc<Resources>>,
    /// The loops that liveness and readiness report on: `bento work`'s.
    loops: Vec<Heartbeat>,
    /// Set once the process has begun to stop.
    stopping: AtomicBool,
}

impl Health {
    /// Checks the databases of `resources` and, for `bento work`, its
    /// `loops`.
    pub fn new(resources: Option<Arc<Resources>>, loops: Vec<Heartbeat>) -> Self {
        Self(Arc::new(Checks {
            resources,
            loops,
            stopping: AtomicBool::new(false),
        }))
    }

    /// From now on, readiness answers 503, while everything else answers
    /// as before.
    pub fn stop(&self) {
        self.0.stopping.store(true, Ordering::Relaxed);
    }

    fn stopping(&self) -> bool {
        self.0.stopping.load(Ordering::Relaxed)
    }

    /// Begins to stop, then waits `delay`: readiness answers 503 at once,
    /// so that load balancers stop sending requests here, and every
    /// request that comes meanwhile is served. `bento serve` stops
    /// accepting connections once this returns.
    pub async fn drain(&self, delay: Duration) {
        self.stop();
        if !delay.is_zero() {
            tracing::info!(
                delay_secs = delay.as_secs(),
                "readiness answers 503; serving until the delay ends"
            );
            tokio::time::sleep(delay).await;
        }
    }

    /// `GET /health/live` and `GET /health/ready`, and nothing else.
    pub fn router(&self) -> Router {
        Router::new()
            .route("/health/live", get(live))
            .route("/health/ready", get(ready))
            .with_state(self.clone())
    }
}

/// The process is up and, in `bento work`, each of its loops goes round:
/// none has ended, and none has gone longer without a beat than it may.
/// Once the process is stopping, its loops end as they should, so only the
/// process counts.
async fn live(State(health): State<Health>) -> (StatusCode, Json<Value>) {
    if !health.stopping() {
        for heartbeat in &health.0.loops {
            if let Err(problem) = heartbeat.alive() {
                tracing::warn!(problem, "liveness check failed");
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({ "status": "stalled" })),
                );
            }
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

/// The process can take work: it is not stopping, every database answers,
/// writers and readers alike, and each of its loops that depends on
/// something, such as the job worker on its queue, has reached it, and did
/// the last time it tried. Caches are left out: requests work without
/// them, so a cache outage must not take every instance out of service.
async fn ready(State(health): State<Health>) -> (StatusCode, Json<Value>) {
    readiness(&health, async {
        if let Some(resources) = &health.0.resources {
            resources.check_databases().await?;
        }
        Ok(())
    })
    .await
}

async fn readiness(
    health: &Health,
    check_databases: impl Future<Output = Result<(), ResourceError>>,
) -> (StatusCode, Json<Value>) {
    if health.stopping() {
        return stopping();
    }

    let databases = timeout(DATABASE_PROBE_TIMEOUT, check_databases).await;
    // Shutdown can begin while waiting for the databases.
    if health.stopping() {
        return stopping();
    }
    match databases {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "readiness check failed");
            return unavailable();
        }
        Err(_) => {
            tracing::warn!("readiness check failed: database check timed out");
            return unavailable();
        }
    }
    for heartbeat in &health.0.loops {
        if let Err(problem) = heartbeat.reachable() {
            tracing::warn!(error = problem, "readiness check failed");
            return unavailable();
        }
    }
    if health.stopping() {
        return stopping();
    }
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

fn stopping() -> (StatusCode, Json<Value>) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "status": "stopping" })),
    )
}

fn unavailable() -> (StatusCode, Json<Value>) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "status": "unavailable" })),
    )
}

/// A background loop's sign of life. The loop beats each time it goes
/// round, says whether it reached what it depends on, and holds the guard
/// of [`running`](Self::running) while it runs. `bento work`'s probes read
/// it. Cloning is cheap: every clone is the same heartbeat.
#[derive(Clone)]
pub struct Heartbeat(Arc<Beats>);

struct Beats {
    /// The loop, as the probes' warnings name it.
    name: &'static str,
    /// How long it may go without a beat and still count as going round.
    stalls_after: Duration,
    /// When the heartbeat was made: beats are counted from it.
    since: Instant,
    /// Milliseconds from `since` to the last beat, or [`ENDED`].
    last: AtomicU64,
    /// Whether the loop reached what it depends on: [`NOT_YET`] until its
    /// first call to it returns, then [`REACHED`] or [`UNREACHED`], as its
    /// last call went. A loop that depends on nothing is [`REACHED`] from
    /// the start.
    reach: AtomicU8,
}

/// What [`Beats::last`] holds once the loop has ended.
const ENDED: u64 = u64::MAX;

/// What [`Beats::reach`] holds.
const NOT_YET: u8 = 0;
const REACHED: u8 = 1;
const UNREACHED: u8 = 2;

impl Heartbeat {
    /// The heartbeat of the loop `name`, which beats at least every
    /// `stalls_after` while it works. It counts as beating from now.
    pub fn new(name: &'static str, stalls_after: Duration) -> Self {
        Self::with_reach(name, stalls_after, REACHED)
    }

    /// As [`new`](Self::new), for a loop that depends on something, such
    /// as the job worker on its queue, and says with
    /// [`reached`](Self::reached) how each call to it went: readiness fails
    /// until its first call reaches it, and whenever its last one did not.
    pub fn reaching(name: &'static str, stalls_after: Duration) -> Self {
        Self::with_reach(name, stalls_after, NOT_YET)
    }

    fn with_reach(name: &'static str, stalls_after: Duration, reach: u8) -> Self {
        Self(Arc::new(Beats {
            name,
            stalls_after,
            since: Instant::now(),
            last: AtomicU64::new(0),
            reach: AtomicU8::new(reach),
        }))
    }

    /// The loop went round.
    pub fn beat(&self) {
        let now = u64::try_from(self.0.since.elapsed().as_millis()).unwrap_or(ENDED - 1);
        self.0.last.store(now, Ordering::Relaxed);
    }

    /// Whether the loop's call to what it depends on, such as claiming
    /// jobs from the queue, succeeded.
    pub fn reached(&self, reached: bool) {
        let reach = if reached { REACHED } else { UNREACHED };
        self.0.reach.store(reach, Ordering::Relaxed);
    }

    /// Marks the loop ended when the guard drops: when the loop returns, or
    /// a panic unwinds it. Hold it for as long as the loop runs.
    #[must_use = "the loop counts as ended once the guard drops"]
    pub fn running(&self) -> Running {
        self.beat();
        Running(self.clone())
    }

    /// Whether the loop goes round: it has not ended, and has beaten
    /// within `stalls_after`.
    fn alive(&self) -> Result<(), String> {
        let name = self.0.name;
        let last = self.0.last.load(Ordering::Relaxed);
        if last == ENDED {
            return Err(format!("{name} has ended"));
        }
        let silent = self
            .0
            .since
            .elapsed()
            .saturating_sub(Duration::from_millis(last));
        if silent > self.0.stalls_after {
            return Err(format!(
                "{name} has not gone round in {}s",
                silent.as_secs()
            ));
        }
        Ok(())
    }

    /// Whether the loop has reached what it depends on, and did the last
    /// time it tried.
    pub(crate) fn reachable(&self) -> Result<(), String> {
        let name = self.0.name;
        match self.0.reach.load(Ordering::Relaxed) {
            NOT_YET => Err(format!("{name} has not reached what it depends on yet")),
            UNREACHED => Err(format!(
                "{name} could not reach what it depends on, the last time it tried"
            )),
            _ => Ok(()),
        }
    }
}

/// While it lives, its loop runs: see [`Heartbeat::running`].
pub struct Running(Heartbeat);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.0.last.store(ENDED, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    use super::*;

    async fn status(health: &Health, path: &str) -> (StatusCode, Value) {
        let response = health
            .router()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn readiness_answers_503_once_stopping_and_liveness_still_200() {
        let health = Health::default();
        assert_eq!(status(&health, "/health/ready").await.0, StatusCode::OK);

        health.stop();

        let (ready, body) = status(&health, "/health/ready").await;
        assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "stopping");
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);
    }

    fn assert_timer_elapsed(started: Instant, delay: Duration) {
        // Tokio rounds a timer's deadline up to the next millisecond.
        let elapsed = started.elapsed();
        assert!(
            (delay..=delay + Duration::from_millis(1)).contains(&elapsed),
            "{elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_database_check_returns_unavailable_at_the_deadline() {
        let health = Health::default();
        let started = Instant::now();

        let (ready, body) = readiness(&health, std::future::pending()).await;
        assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "unavailable");
        assert_timer_elapsed(started, DATABASE_PROBE_TIMEOUT);
    }

    #[tokio::test]
    async fn readiness_reports_shutdown_that_began_during_a_database_check() {
        let health = Health::default();

        let (ready, body) = readiness(&health, async {
            health.stop();
            Ok(())
        })
        .await;
        assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "stopping");
    }

    #[tokio::test(start_paused = true)]
    async fn draining_stops_readiness_at_once_and_returns_after_the_delay() {
        use std::{future::poll_fn, task::Poll};

        let health = Health::default();
        let delay = Duration::from_millis(300);
        let started = Instant::now();
        let mut drained = std::pin::pin!(health.drain(delay));
        // Poll once to start draining and arm the timer before advancing time.
        poll_fn(|cx| {
            assert!(drained.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(
            status(&health, "/health/ready").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        tokio::time::advance(delay / 2).await;
        poll_fn(|cx| {
            assert!(drained.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        drained.await;
        assert_timer_elapsed(started, delay);
    }

    #[tokio::test(start_paused = true)]
    async fn liveness_fails_when_a_loop_stalls_or_ends() {
        let beating = Heartbeat::new("the job worker", Duration::from_secs(60));
        let stalling = Heartbeat::new("the notification worker", Duration::from_millis(20));
        let health = Health::new(None, vec![beating.clone(), stalling.clone()]);
        let running = stalling.running();
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);

        tokio::time::advance(Duration::from_millis(20)).await;
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);
        tokio::time::advance(Duration::from_millis(1)).await;
        let (live, body) = status(&health, "/health/live").await;
        assert_eq!(live, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "stalled");
        let problem = stalling.alive().unwrap_err();
        assert!(
            problem.starts_with("the notification worker has not gone round in "),
            "{problem}"
        );

        stalling.beat();
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);

        let _guard = beating.running();
        drop(running);
        assert_eq!(
            stalling.alive(),
            Err("the notification worker has ended".to_owned())
        );
        assert_eq!(
            status(&health, "/health/live").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );

        // While the process stops, its loops end as they should.
        health.stop();
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_loop_that_panics_has_ended() {
        let heartbeat = Heartbeat::new("the job worker", Duration::from_secs(60));

        let task = tokio::spawn({
            let heartbeat = heartbeat.clone();
            async move {
                let _running = heartbeat.running();
                panic!("a bug in the loop");
            }
        });
        assert!(task.await.unwrap_err().is_panic());

        assert_eq!(
            heartbeat.alive(),
            Err("the job worker has ended".to_owned())
        );
    }

    #[tokio::test]
    async fn readiness_fails_until_a_loop_first_reaches_what_it_depends_on() {
        let claims = Heartbeat::reaching("the job worker", Duration::from_secs(60));
        // It depends on nothing, so it never holds readiness back.
        let delivers = Heartbeat::new("the notification worker", Duration::from_secs(60));
        let health = Health::new(None, vec![claims.clone(), delivers]);

        let (ready, body) = status(&health, "/health/ready").await;
        assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "unavailable");
        assert_eq!(
            claims.reachable(),
            Err("the job worker has not reached what it depends on yet".to_owned())
        );
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);

        claims.reached(true);
        assert_eq!(status(&health, "/health/ready").await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn readiness_fails_while_a_loop_cannot_reach_what_it_depends_on() {
        let heartbeat = Heartbeat::reaching("the job worker", Duration::from_secs(60));
        let health = Health::new(None, vec![heartbeat.clone()]);
        heartbeat.reached(true);

        heartbeat.reached(false);
        let (ready, body) = status(&health, "/health/ready").await;
        assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "unavailable");
        assert_eq!(
            heartbeat.reachable(),
            Err(
                "the job worker could not reach what it depends on, the last time it tried"
                    .to_owned()
            )
        );
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);

        heartbeat.reached(true);
        assert_eq!(status(&health, "/health/ready").await.0, StatusCode::OK);
    }
}
