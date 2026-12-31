use std::{
    collections::HashMap,
    num::NonZeroUsize,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use kernel::{Actor, AppError};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, timeout_at},
};

use crate::{ApiError, Unlogged, Who, problem, retry_after_secs};

/// How long a request waits for a place at most, so that a caller who
/// starts a few more at once than they may need not try again. It waits with
/// its body unread.
const WAIT: Duration = Duration::from_secs(5);

/// One caller has the places divided by this at most, and one at least, so
/// that no caller can keep all the others out.
const SHARE: usize = 4;

/// How often the log says that every place is taken, at most: callers decide
/// how often one is refused, and must not decide how much is logged.
const LOG_EVERY: Duration = Duration::from_secs(5);

/// What [`Places`] are for, as the log and a caller who gets none are told.
#[derive(Debug, Clone, Copy)]
pub struct PlacesFor {
    /// What has a place each: `a transfer`.
    pub what: &'static str,
    /// What says how many there are: the setting, such as
    /// `FILES_MAX_UPLOADS`, or `fixed`.
    pub set_by: &'static str,
    /// The code and the message for a caller who has as many as one may.
    pub too_many: (&'static str, &'static str),
    /// Those for a caller who finds each place taken.
    pub full: (&'static str, &'static str),
}

/// How many requests of a kind the process carries at once, for those that
/// hold much memory each, for as long as their client takes: without a limit,
/// whoever starts enough of them and takes their time takes all there is.
///
/// No caller has more than a quarter of the places, though one at least, so
/// that nobody keeps all the others out.
#[derive(Clone)]
pub struct Places(Arc<Inner>);

struct Inner {
    of: PlacesFor,
    most: usize,
    /// How long a request waits for a place.
    patience: Duration,
    free: Arc<Semaphore>,
    /// The callers who have a place or wait for one.
    callers: Mutex<HashMap<Who, Share>>,
    logged: Mutex<Option<Instant>>,
}

/// A caller's part of the places.
struct Share {
    free: Arc<Semaphore>,
    /// How many of the caller's requests have a place or wait for one.
    requests: usize,
}

impl Places {
    /// `most` of them. `request_timeout` is how long a request may take. It
    /// waits for half of that at most, so that it is told why it got no
    /// place, and one that got one has time left.
    pub fn new(of: PlacesFor, most: NonZeroUsize, request_timeout: Duration) -> Self {
        Self(Arc::new(Inner {
            of,
            most: most.get(),
            patience: WAIT.min(request_timeout / 2),
            free: Arc::new(Semaphore::new(most.get())),
            callers: Mutex::default(),
            logged: Mutex::default(),
        }))
    }

    /// A place for a request of `actor`'s, as soon as one is free.
    pub async fn take(&self, actor: &Actor) -> Result<Place, NoPlace> {
        let deadline = Instant::now() + self.0.patience;
        let caller = Caller::enter(&self.0, Who::is(actor));
        // Their own first: those who wait for that hold no place meanwhile.
        let own = timeout_at(deadline, caller.free.clone().acquire_owned())
            .await
            .map_err(|_| self.none(Why::TooMany))?;
        let place = timeout_at(deadline, self.0.free.clone().acquire_owned())
            .await
            .map_err(|_| {
                let logged = self.0.log_that_it_is_full();
                self.none(Why::Full { logged })
            })?;
        let never_closed = "nothing closes it";
        Ok(Place {
            _place: place.expect(never_closed),
            _own: own.expect(never_closed),
            _caller: caller,
        })
    }

    fn none(&self, why: Why) -> NoPlace {
        NoPlace { of: self.0.of, why }
    }
}

impl Inner {
    fn callers(&self) -> MutexGuard<'_, HashMap<Who, Share>> {
        self.callers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether it did: not a moment after it last did.
    fn log_that_it_is_full(&self) -> bool {
        let now = Instant::now();
        let mut logged = self.logged.lock().unwrap_or_else(PoisonError::into_inner);
        let due = logged.is_none_or(|logged| now.duration_since(logged) >= LOG_EVERY);
        if due {
            *logged = Some(now);
            tracing::warn!(
                "{} was refused with 503, since this process carries as many as it may, {} ({}); \
                 others that are refused in the next {LOG_EVERY:?} are not logged",
                self.of.what,
                self.most,
                self.of.set_by
            );
        }
        due
    }
}

/// A request's place, for as long as this is kept.
pub struct Place {
    _place: OwnedSemaphorePermit,
    _own: OwnedSemaphorePermit,
    _caller: Caller,
}

/// Keeps a caller among the callers for as long as one of their requests
/// needs it, so that the list holds no one else.
struct Caller {
    places: Arc<Inner>,
    who: Who,
    /// Those of their own places that are free.
    free: Arc<Semaphore>,
}

impl Caller {
    fn enter(places: &Arc<Inner>, who: Who) -> Self {
        let mut callers = places.callers();
        let share = callers.entry(who).or_insert_with(|| Share {
            free: Arc::new(Semaphore::new((places.most / SHARE).max(1))),
            requests: 0,
        });
        share.requests += 1;
        Self {
            places: places.clone(),
            who,
            free: share.free.clone(),
        }
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        let mut callers = self.places.callers();
        if let Some(share) = callers.get_mut(&self.who) {
            share.requests -= 1;
            if share.requests == 0 {
                callers.remove(&self.who);
            }
        }
    }
}

/// The answer to a request that got no place, which says when to try again:
/// a 429 to a caller who has as many as one may, and a 503 where the process
/// has.
#[derive(Debug)]
pub struct NoPlace {
    of: PlacesFor,
    why: Why,
}

#[derive(Debug, PartialEq, Eq)]
enum Why {
    /// The caller has as many as one caller may.
    TooMany,
    /// The process has as many as it may.
    Full { logged: bool },
}

impl IntoResponse for NoPlace {
    fn into_response(self) -> Response {
        match self.why {
            Why::TooMany => {
                let (code, message) = self.of.too_many;
                ApiError(AppError::too_many_requests(code, message, WAIT)).into_response()
            }
            Why::Full { logged } => {
                let (code, message) = self.of.full;
                let mut response = problem(StatusCode::SERVICE_UNAVAILABLE, code, message);
                response.headers_mut().insert(
                    header::RETRY_AFTER,
                    HeaderValue::from(retry_after_secs(WAIT)),
                );
                if !logged {
                    response.extensions_mut().insert(Unlogged);
                }
                response
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{io, pin::pin};

    use axum::body::to_bytes;
    use futures_util::FutureExt as _;
    use kernel::testing::TracedErrors;
    use serde_json::Value;
    use tokio::time::advance;
    use uuid::Uuid;

    use super::*;

    const ADA: Actor = Actor::user(Uuid::from_u128(1));
    const BOB: Actor = Actor::user(Uuid::from_u128(2));
    const CYD: Actor = Actor::user(Uuid::from_u128(3));
    const DAN: Actor = Actor::user(Uuid::from_u128(4));

    const UPLOADS: PlacesFor = PlacesFor {
        what: "an upload",
        set_by: "MAX_UPLOADS",
        too_many: ("files.too_many", "you have too many"),
        full: ("files.at_capacity", "there are too many"),
    };

    fn places(most: usize) -> Places {
        places_where_a_request_may_take(Duration::from_secs(30), most)
    }

    fn places_where_a_request_may_take(request_timeout: Duration, most: usize) -> Places {
        let most = NonZeroUsize::new(most).expect("it is not 0");
        Places::new(UPLOADS, most, request_timeout)
    }

    /// The place that `caller` gets without a wait.
    async fn at_once(places: &Places, caller: &Actor) -> Place {
        let place = places.take(caller).now_or_never().expect("it is free");
        place.expect("nothing refuses it")
    }

    /// Why `caller` gets no place, after how long.
    async fn refused(places: &Places, caller: &Actor) -> (Why, Duration) {
        let started = Instant::now();
        let refused = places.take(caller).await.err();
        (refused.expect("none is free").why, started.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_has_a_quarter_of_the_places_at_most_and_one_at_least() {
        for (most, share) in [(1, 1), (3, 1), (4, 1), (7, 1), (8, 2), (24, 6)] {
            let places = places(most);
            let mut held = Vec::new();
            for _ in 0..share {
                held.push(at_once(&places, &ADA).await);
            }

            assert_eq!(refused(&places, &ADA).await, (Why::TooMany, WAIT));

            // What is left is for the others.
            for other in 0..most - share {
                let other = Actor::user(Uuid::from_u128(100 + other as u128));
                held.push(at_once(&places, &other).await);
            }
            let full = Why::Full { logged: true };
            assert_eq!(refused(&places, &BOB).await, (full, WAIT));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn no_transfer_waits_for_more_than_half_of_the_time_that_it_has() {
        for (request_timeout, wait) in [(1, 500), (9, 4500), (10, 5000), (600, 5000)] {
            let request_timeout = Duration::from_secs(request_timeout);
            let places = places_where_a_request_may_take(request_timeout, 1);
            let _adas = at_once(&places, &ADA).await;

            let wait = Duration::from_millis(wait);
            assert_eq!(refused(&places, &ADA).await, (Why::TooMany, wait));
            assert_eq!(refused(&places, &BOB).await.1, wait);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_place_that_is_given_back_goes_to_who_waits_for_it() {
        let places = places(1);
        let adas = at_once(&places, &ADA).await;
        let mut bobs = pin!(places.take(&BOB));
        assert!(bobs.as_mut().now_or_never().is_none());
        advance(WAIT - Duration::from_millis(1)).await;
        assert!(bobs.as_mut().now_or_never().is_none());

        drop(adas);

        let bobs = bobs.now_or_never().expect("it is free now");
        assert!(bobs.is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_who_waits_for_one_of_their_own_keeps_none_from_the_others() {
        let places = places(4);
        let mut held = vec![at_once(&places, &ADA).await];
        let mut adas_next = pin!(places.take(&ADA));
        assert!(adas_next.as_mut().now_or_never().is_none());

        for other in [BOB, CYD, DAN] {
            held.push(at_once(&places, &other).await);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn nobody_waits_twice_as_long_for_both() {
        let places = places(2);
        let adas = at_once(&places, &ADA).await;
        let _bobs = at_once(&places, &BOB).await;
        let started = Instant::now();
        let mut adas_next = pin!(places.take(&ADA));
        assert!(adas_next.as_mut().now_or_never().is_none());
        // Ahead in the queue for a place of anyone's.
        let mut cyds = pin!(places.take(&CYD));
        assert!(cyds.as_mut().now_or_never().is_none());

        advance(Duration::from_secs(3)).await;
        drop(adas);
        let _cyds = cyds.now_or_never().expect("Ada's went to Cyd");

        let full = Why::Full { logged: true };
        assert_eq!(adas_next.await.err().map(|none| none.why), Some(full));
        assert_eq!(started.elapsed(), WAIT);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_kept_of_a_caller_with_no_transfer() {
        let places = places(1);
        let adas = at_once(&places, &ADA).await;
        assert_eq!(refused(&places, &ADA).await.0, Why::TooMany);
        let full = Why::Full { logged: true };
        assert_eq!(refused(&places, &BOB).await.0, full);
        // This one gives up before it is refused.
        assert!(places.take(&CYD).now_or_never().is_none());

        let left: Vec<Who> = places.0.callers().keys().copied().collect();
        assert_eq!(left, [Who::is(&ADA)]);
        drop(adas);
        assert!(places.0.callers().is_empty());
        at_once(&places, &BOB).await;
    }

    #[tokio::test]
    async fn a_refusal_says_whose_limit_it_is_and_when_to_try_again() {
        for (why, status, (code, message)) in [
            (
                Why::TooMany,
                StatusCode::TOO_MANY_REQUESTS,
                UPLOADS.too_many,
            ),
            (
                Why::Full { logged: true },
                StatusCode::SERVICE_UNAVAILABLE,
                UPLOADS.full,
            ),
        ] {
            let response = places(1).none(why).into_response();

            assert_eq!(response.status(), status);
            assert_eq!(response.headers()[header::RETRY_AFTER], "5");
            let body = to_bytes(response.into_body(), 1024).await.unwrap();
            let problem: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(problem["code"], code);
            assert_eq!(problem["detail"], message);
        }
    }

    #[test]
    fn the_server_logs_no_refusal_that_is_not_logged_here() {
        for logged in [true, false] {
            let response = places(1).none(Why::Full { logged }).into_response();

            let unlogged = response.extensions().get::<Unlogged>();
            assert_eq!(unlogged.is_none(), logged);
        }
    }

    /// What is logged.
    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Log {
        fn lines(&self) -> Vec<String> {
            let log = self.0.lock().unwrap();
            let lines = str::from_utf8(&log).unwrap().lines();
            lines.map(str::to_owned).collect()
        }
    }

    impl io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn that_every_place_is_taken_is_logged_once_in_a_while() {
        // The test binary's own subscriber first. While tracing knows of one
        // only, it asks that one alone whether to log an event that a thread
        // reaches first, and keeps the answer, which a test beside this one
        // could make a no.
        drop(TracedErrors::start());
        let log = Log::default();
        let lines = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || lines.clone())
            .finish();
        let _logged = tracing::subscriber::set_default(subscriber);
        let places = places(2);
        let _adas = at_once(&places, &ADA).await;
        let _bobs = at_once(&places, &BOB).await;

        // One caller at their own limit is nothing to log.
        refused(&places, &ADA).await;
        assert_eq!(log.lines(), [""; 0]);

        for refusals in 1..=2 {
            let (cyds, dans) = tokio::join! {
                biased;
                refused(&places, &CYD),
                refused(&places, &DAN),
            };
            assert_eq!(cyds.0, Why::Full { logged: true });
            assert_eq!(dans.0, Why::Full { logged: false });
            let lines = log.lines();
            assert_eq!(lines.len(), refusals, "{lines:#?}");
            let last = lines.last().expect("there is one");
            assert!(
                last.contains("WARN")
                    && last.contains("an upload was refused")
                    && last.contains("as it may, 2 (MAX_UPLOADS)")
            );
        }
    }
}
