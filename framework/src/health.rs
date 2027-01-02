//! What the probes answer: `GET /health/live` and `GET /health/ready`.
//!
//! `serve` answers them beside the API, on `APP_PORT`. `work`
//! serves no API: it answers them alone, on `APP_HEALTH_PORT`, when that is
//! set, and reports there on the loops it runs, through their
//! [`Heartbeat`]s.

use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use platform::resources::Resources;
use serde_json::{Value, json};
// Tokio's, which reads the system's clock, but lets tests stop it.
use tokio::time::Instant;

/// Where the probes are.
const LIVE: &str = "/health/live";
const READY: &str = "/health/ready";

/// Whether `path` is that of a probe.
pub(crate) fn is_probe(path: &str) -> bool {
    [LIVE, READY].contains(&path)
}

/// What the probes check. The process keeps a clone, to say when it
/// begins to stop: cloning is cheap, and every clone shares that.
#[derive(Clone, Default)]
pub struct Health(Arc<Checks>);

#[derive(Default)]
struct Checks {
    /// Every database: readiness fails while one does not answer. `None`
    /// when running fully in memory.
    resources: Option<Arc<Resources>>,
    /// The loops that liveness and readiness report on: `work`'s.
    loops: Vec<Heartbeat>,
    /// Set once the process has begun to stop.
    stopping: AtomicBool,
}

impl Health {
    /// Checks the databases of `resources` and, for `work`, its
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

    /// The pools whose connections are all in use, by the variable that sets
    /// each one's database.
    pub(crate) fn full_pools(&self) -> Vec<&str> {
        let pools = self
            .0
            .resources
            .iter()
            .flat_map(|resources| resources.pool_use());
        let full = pools.filter(|pool| pool.used >= pool.limit);
        full.map(|pool| pool.name).collect()
    }

    /// What readiness checks but the stop: the first problem it finds.
    async fn check(&self) -> Result<(), String> {
        if let Some(resources) = &self.0.resources {
            tokio::time::timeout(DATABASES_ANSWER_WITHIN, resources.check_databases())
                .await
                .map_err(|_| {
                    format!(
                        "the databases did not answer within {}s",
                        DATABASES_ANSWER_WITHIN.as_secs()
                    )
                })?
                .map_err(|err| err.to_string())?;
        }
        for heartbeat in &self.0.loops {
            heartbeat.reachable()?;
        }
        Ok(())
    }

    /// Begins to stop, then waits `delay`: readiness answers 503 at once,
    /// so that load balancers stop sending requests here, and every
    /// request that comes meanwhile is served. `serve` stops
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
            .route(LIVE, get(live))
            .route(READY, get(ready))
            .with_state(self.clone())
    }
}

/// The process is up and, in `work`, each of its loops goes round:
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

/// How long readiness waits for the databases, as long as their pools wait
/// for a connection. One that has not answered by then is down, and the
/// probe says so. `work` puts no other limit on its probes, so one that
/// waited for a database cut off mid-query would never answer.
const DATABASES_ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// The process can take work: it is not stopping, every database answers,
/// writers and readers alike, within [`DATABASES_ANSWER_WITHIN`], and each
/// of its loops that depends on something, such as the job worker on its
/// queue, has reached it, and did the last time it tried. Caches are left
/// out: requests work without them, so a cache outage must not take every
/// instance out of service.
async fn ready(State(health): State<Health>) -> (StatusCode, Json<Value>) {
    if health.stopping() {
        return stopping();
    }
    let checked = health.check().await;
    // The databases may take seconds to answer, and the process may begin
    // to stop meanwhile: then it is not ready, whatever they said.
    if health.stopping() {
        return stopping();
    }
    match checked {
        Ok(()) => (StatusCode::OK, Json(json!({ "status": "ok" }))),
        Err(problem) => {
            tracing::warn!(error = problem, "readiness check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "status": "unavailable" })),
            )
        }
    }
}

fn stopping() -> (StatusCode, Json<Value>) {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "status": "stopping" })),
    )
}

/// A background loop's sign of life. The loop beats each time it goes
/// round, says whether it reached what it depends on, and holds the guard
/// of [`running`](Self::running) while it runs. `work`'s probes read
/// it. Cloning is cheap: every clone is the same heartbeat.
#[derive(Clone)]
pub struct Heartbeat(Arc<Beats>);

struct Beats {
    /// The loop, as the probes' warnings name it.
    name: Cow<'static, str>,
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
    pub fn new(name: impl Into<Cow<'static, str>>, stalls_after: Duration) -> Self {
        Self::with_reach(name.into(), stalls_after, REACHED)
    }

    /// As [`new`](Self::new), for a loop that depends on something, such
    /// as the job worker on its queue, and says with
    /// [`reached`](Self::reached) how each call to it went: readiness fails
    /// until its first call reaches it, and whenever its last one did not.
    pub fn reaching(name: impl Into<Cow<'static, str>>, stalls_after: Duration) -> Self {
        Self::with_reach(name.into(), stalls_after, NOT_YET)
    }

    fn with_reach(name: Cow<'static, str>, stalls_after: Duration, reach: u8) -> Self {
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
    pub(crate) fn alive(&self) -> Result<(), String> {
        let name = &self.0.name;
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
        let name = &self.0.name;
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
    use std::io::{Read, Write};

    use axum::{body::Body, http::Request};
    use platform::{config::Config, resources::Opening};
    use tokio::sync::Notify;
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

    // The clock moves only while every task waits, so a slow machine
    // cannot make the delay end before the test looks.
    #[tokio::test(start_paused = true)]
    async fn draining_stops_readiness_at_once_and_returns_after_the_delay() {
        let health = Health::default();
        let delay = Duration::from_millis(300);
        let started = Instant::now();

        let drained = tokio::spawn({
            let health = health.clone();
            async move { health.drain(delay).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!drained.is_finished(), "returned before the delay");
        assert_eq!(
            status(&health, "/health/ready").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        drained.await.unwrap();

        assert!(started.elapsed() >= delay, "{:?}", started.elapsed());
    }

    // The clock moves only while the test sleeps, so no time passes
    // between a beat and the probe that reads it.
    #[tokio::test(start_paused = true)]
    async fn liveness_fails_when_a_loop_stalls_or_ends() {
        let beating = Heartbeat::new("the job worker", Duration::from_secs(60));
        let stalling = Heartbeat::new("a slower loop", Duration::from_millis(20));
        let health = Health::new(None, vec![beating.clone(), stalling.clone()]);
        let running = stalling.running();
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);

        tokio::time::sleep(Duration::from_millis(60)).await;
        let (live, body) = status(&health, "/health/live").await;
        assert_eq!(live, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "stalled");
        let problem = stalling.alive().unwrap_err();
        assert!(
            problem.starts_with("a slower loop has not gone round in "),
            "{problem}"
        );

        stalling.beat();
        assert_eq!(status(&health, "/health/live").await.0, StatusCode::OK);

        let _guard = beating.running();
        drop(running);
        assert_eq!(stalling.alive(), Err("a slower loop has ended".to_owned()));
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
        let ticks = Heartbeat::new("a loop that needs nothing", Duration::from_secs(60));
        let health = Health::new(None, vec![claims.clone(), ticks]);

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

    /// A database that takes connections and never answers a query, as one
    /// cut off by the network mid-query, with the resources that reach it.
    /// `queried` is told each time a query comes.
    fn silent_database() -> (Arc<Resources>, Arc<Notify>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let queried = Arc::new(Notify::new());
        std::thread::spawn({
            let queried = queried.clone();
            move || {
                let mut open = Vec::new();
                for socket in listener.incoming() {
                    let Ok(mut socket) = socket else { continue };
                    // The startup message: its length, then the rest.
                    let mut length = [0; 4];
                    if socket.read_exact(&mut length).is_err() {
                        continue;
                    }
                    let mut startup = vec![0; u32::from_be_bytes(length) as usize - 4];
                    if socket.read_exact(&mut startup).is_err()
                        // Signed in, and ready for a query.
                        || socket.write_all(b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I").is_err()
                        // A query comes, and is never answered.
                        || socket.read_exact(&mut [0]).is_err()
                    {
                        continue;
                    }
                    queried.notify_one();
                    open.push(socket);
                }
            }
        });
        let url = format!("postgres://app@{addr}/app?sslmode=disable");
        let config = Config::from_lookup("my-api", &["users"], |name| match name {
            "DATABASE_URL" => Some(url.clone()),
            "AUTH_JWT_SECRET" => Some("a-secret-of-at-least-thirty-two-bytes".to_owned()),
            _ => None,
        })
        .unwrap();
        (
            Arc::new(Resources::new(&config, Opening::OnFirstUse).unwrap()),
            queried,
        )
    }

    #[tokio::test]
    async fn readiness_fails_when_a_database_takes_the_query_and_never_answers() {
        let (resources, queried) = silent_database();
        let health = Health::new(Some(resources), Vec::new());

        let probe = tokio::spawn(async move { status(&health, "/health/ready").await });
        tokio::time::timeout(Duration::from_secs(30), queried.notified())
            .await
            .expect("the probe sends its query");
        let (ready, body) = tokio::time::timeout(Duration::from_secs(30), probe)
            .await
            .expect("the probe ends, though the database never answers")
            .unwrap();

        assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "unavailable");
    }

    #[tokio::test]
    async fn a_probe_in_flight_when_the_process_begins_to_stop_answers_stopping() {
        let (resources, queried) = silent_database();
        let health = Health::new(Some(resources), Vec::new());

        let probe = tokio::spawn({
            let health = health.clone();
            async move { status(&health, "/health/ready").await }
        });
        // Past its first look at the stop, the probe waits for the database.
        tokio::time::timeout(Duration::from_secs(30), queried.notified())
            .await
            .expect("the probe sends its query");
        health.stop();
        let (ready, body) = tokio::time::timeout(Duration::from_secs(30), probe)
            .await
            .expect("the probe ends")
            .unwrap();

        assert_eq!(ready, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["status"], "stopping");
    }
}
