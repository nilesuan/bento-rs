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

    fn log(&self, err: &AppError) {
        self.requests.fetch_add(1, Ordering::Relaxed);
        if !self.logged.is_due(Instant::now()) {
            return;
        }
        let full_pools = self.health.full_pools();
        tracing::warn!(
            requests = self.requests.swap(0, Ordering::Relaxed),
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
            self.busy.log(err);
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
