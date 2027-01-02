//! What a request gets where the database has more to do than it can take
//! (ADR 0248): 503 `request.server_busy` rather than a 500, and a `WARN` once
//! in a while rather than an `ERROR` for each. Nothing is broken, and another
//! try may well go through.

use std::{
    error::Error as _,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use async_graphql::{BatchResponse, Value};
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
};
use kernel::AppError;
use platform::busy;
use web::{SERVER_BUSY, TellsBusy, Unlogged, retry_after_secs, telling_busy};

use crate::{
    Health,
    large_answers::{AnswerSize, each_answer},
    rate_limits::{LOG_EVERY, LastLogged},
};

/// How long a caller is asked to wait, which is as long as most requests that
/// gave up had waited for a connection.
const WAIT: Duration = Duration::from_secs(5);

/// Logs what the requests to a server meet, once in [`LOG_EVERY`] at most:
/// how many there are is their callers' to decide.
pub struct Busy {
    /// It knows the pools.
    health: Health,
    /// How many requests met it since it was last logged.
    requests: AtomicU64,
    logged: LastLogged,
}

impl Busy {
    pub fn new(health: Health) -> Arc<Self> {
        Arc::new(Self {
            health,
            requests: AtomicU64::new(0),
            logged: LastLogged::default(),
        })
    }

    /// Logs `err`, which one more request met at `now`, or leaves it to the
    /// next line.
    fn log(&self, err: &AppError, now: Instant) {
        self.requests.fetch_add(1, Ordering::Relaxed);
        if !self.logged.is_due(now) {
            return;
        }
        let requests = self.requests.swap(0, Ordering::Relaxed);
        let full_pools = self.health.full_pools();
        tracing::warn!(
            requests,
            full_pools = (!full_pools.is_empty()).then(|| full_pools.join(", ")),
            error = err.source().unwrap_or(err),
            details = ?err,
            "the server was too busy for a request, which got {SERVER_BUSY}: it waited too long \
             for a connection to a database, for an answer from one, or for the job queue; \
             others in the next {LOG_EVERY:?} are only counted, in the next line like this"
        );
    }
}

/// What sorts the errors of one request.
struct Sorting {
    busy: Arc<Busy>,
    /// Whether one of them was that of a busy server. A GraphQL request may
    /// meet it in many fields, and is logged, and counted, once.
    met: AtomicBool,
}

impl TellsBusy for Sorting {
    fn is_busy(&self, err: &AppError) -> bool {
        err.source().is_some_and(busy::is_busy)
    }

    fn log(&self, err: &AppError) {
        if !self.met.swap(true, Ordering::Relaxed) {
            self.busy.log(err, Instant::now());
        }
    }
}

/// Middleware, around all that may turn an error into an answer: has a busy
/// database told from a broken one. A request that only reads is asked to
/// come again. One that may have written something before it gave up is not,
/// as where an answer finds no room (ADR 0154).
pub async fn tell_busy(State(busy): State<Arc<Busy>>, request: Request, next: Next) -> Response {
    let only_reads = request.method().is_safe();
    let sorting = Arc::new(Sorting {
        busy,
        met: AtomicBool::new(false),
    });
    let mut response = telling_busy(sorting.clone(), next.run(request)).await;
    if sorting.met.load(Ordering::Relaxed) && response.status() == StatusCode::SERVICE_UNAVAILABLE {
        response.extensions_mut().insert(Unlogged);
        if only_reads {
            ask_again_later(&mut response);
        }
    }
    response
}

/// Has the caller send the request again once it has waited: it wrote
/// nothing.
pub fn ask_again_later(response: &mut Response) {
    let wait = HeaderValue::from(retry_after_secs(WAIT));
    response.headers_mut().insert(header::RETRY_AFTER, wait);
}

/// The same over GraphQL, for each of `operations` whose part of `answer`
/// says that the server was busy, but for one that began to write.
pub fn ask_operations_again_later(answer: &mut BatchResponse, operations: &[AnswerSize]) {
    for (answer, operation) in each_answer(answer).iter_mut().zip(operations) {
        if operation.has_mutated() {
            continue;
        }
        for error in &mut answer.errors {
            if let Some(extensions) = &mut error.extensions
                && extensions.get("reason") == Some(&Value::from(SERVER_BUSY))
            {
                extensions.set("retryAfter", retry_after_secs(WAIT));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::{Router, http::Method, middleware, routing::get};
    use platform::{
        busy::OutOfTime,
        resources::{Opening, Resources},
        testing::pooler::{Names, pooler},
    };
    use tower::ServiceExt as _;
    use web::{ApiError, log_if_internal, problem};

    use super::*;
    use crate::testing::{config, logged};

    fn gave_up() -> AppError {
        AppError::internal(OutOfTime("no answer within 5s".to_owned()))
    }

    /// As many requests as callers send may meet it, so that they do not
    /// write the log.
    #[tokio::test]
    async fn what_requests_meet_is_logged_once_in_a_while_with_how_many_and_which_pools_are_full() {
        // Answers whoever connects, as Postgres would.
        let postgres = pooler(|client, _| client, Names::KeptApart).await;
        let config = config(&[
            ("DATABASE_URL", &postgres),
            ("DATABASE_MAX_CONNECTIONS", "1"),
            // Nothing connects to it, and it is never full.
            ("USERS_DATABASE_URL", "postgres://nobody@127.0.0.1:1/none"),
        ])
        .unwrap();
        let resources = Arc::new(Resources::new(&config, Opening::OnFirstUse).unwrap());
        let shared = resources.module("identity").unwrap();
        let pool = shared.database.writer().pool().clone();
        let busy = Busy::new(Health::new(Some(resources), Vec::new()));
        let (log, _logged) = logged();
        let first = Instant::now();

        let held = pool.acquire().await.unwrap();
        busy.log(&gave_up(), first);
        busy.log(&gave_up(), first);
        busy.log(&gave_up(), first + LOG_EVERY - Duration::from_millis(1));
        held.close().await.unwrap();
        busy.log(&gave_up(), first + LOG_EVERY);

        let log = log.text();
        let [once, then] = *log.lines().collect::<Vec<_>>() else {
            panic!("the first, and one for the others: {log}");
        };
        for line in [once, then] {
            assert!(line.contains(" WARN "), "{line}");
            assert!(line.contains("error=no answer within 5s"), "{line}");
        }
        assert!(
            once.contains("requests=1 full_pools=\"DATABASE_URL\""),
            "{once}"
        );
        assert!(then.contains("requests=3 error"), "no pool is full: {then}");
    }

    #[tokio::test]
    async fn only_a_request_that_reads_is_asked_to_come_again() {
        let gives_up = || async { ApiError(gave_up()) };
        let full = || async { problem(StatusCode::SERVICE_UNAVAILABLE, "tests.full", "full") };
        // As a GraphQL answer, which has an error beside what it found.
        let in_part = || async {
            log_if_internal(&gave_up());
            log_if_internal(&gave_up());
        };
        let busy = Busy::new(Health::default());
        let routes = Router::new()
            .route("/busy", get(gives_up).post(gives_up))
            .route(
                "/broken",
                get(|| async { ApiError(AppError::internal("no such table")) }),
            )
            .route("/full", get(full))
            .route("/in-part", get(in_part))
            .layer(middleware::from_fn_with_state(busy.clone(), tell_busy));

        let unavailable = StatusCode::SERVICE_UNAVAILABLE;
        for (method, path, status, waits, unlogged) in [
            (Method::GET, "/busy", unavailable, true, true),
            (Method::HEAD, "/busy", unavailable, true, true),
            (Method::POST, "/busy", unavailable, false, true),
            (Method::GET, "/in-part", StatusCode::OK, false, false),
            // Neither is a busy database's.
            (
                Method::GET,
                "/broken",
                StatusCode::INTERNAL_SERVER_ERROR,
                false,
                false,
            ),
            (Method::GET, "/full", unavailable, false, false),
        ] {
            let what = format!("{method} {path}");
            let request = Request::builder().method(method).uri(path);
            let request = request.body(axum::body::Body::empty()).unwrap();
            let response = routes.clone().oneshot(request).await.unwrap();

            assert_eq!(response.status(), status, "{what}");
            let wait = response.headers().get(header::RETRY_AFTER);
            assert_eq!(
                wait,
                waits.then_some(&HeaderValue::from_static("5")),
                "{what}"
            );
            // Its one line in a while stands for the log of each that failed.
            assert_eq!(
                response.extensions().get::<Unlogged>().is_some(),
                unlogged,
                "{what}"
            );
        }
        // The first is in the log, and each of the others is counted once.
        assert_eq!(busy.requests.load(Ordering::Relaxed), 3);
    }
}
