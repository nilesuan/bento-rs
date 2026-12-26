//! How many files the process carries at once, those that come in apart from
//! those that go out. Each holds memory for as long as its client takes, an
//! upload up to 13 MiB and a download up to 1 MiB for a store such as S3, so
//! without a limit, whoever starts enough of them and takes their time takes
//! all there is.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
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
use uuid::Uuid;
use web::{ApiError, Unlogged, problem, retry_after_secs};

/// How long a transfer waits for a place at most, so that a caller who
/// starts a few more at once than they may need not try again. An upload
/// waits with its body unread.
const WAIT: Duration = Duration::from_secs(5);

/// One caller has the places divided by this at most, and one at least, so
/// that no caller can keep all the others out.
const SHARE: usize = 4;

/// How often the log says that every place is taken, at most: callers decide
/// how often one is refused, and must not decide how much is logged.
const LOG_EVERY: Duration = Duration::from_secs(5);

/// The places for uploads, or those for downloads.
#[derive(Clone)]
pub(crate) struct Places(Arc<Inner>);

struct Inner {
    /// What says how many there are, such as `FILES_MAX_UPLOADS`.
    setting: &'static str,
    most: usize,
    /// How long a transfer waits for a place.
    patience: Duration,
    free: Arc<Semaphore>,
    /// The callers who have a place or wait for one.
    callers: Mutex<HashMap<Who, Share>>,
    logged: Mutex<Option<Instant>>,
}

/// Whose places count together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Who {
    /// A user or a service account.
    Principal(Uuid),
    /// Everyone who does not say who they are, from one address, or from
    /// where the server cannot tell.
    Address(Option<IpAddr>),
}

impl Who {
    fn is(actor: &Actor) -> Self {
        match actor.principal_id() {
            Some(id) => Self::Principal(id),
            None => Self::Address(actor.source_ip().map(subscriber)),
        }
    }
}

/// An IPv4 address, or the /64 of an IPv6 address, which is the least that a
/// provider gives one subscriber.
fn subscriber(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64).into(),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// A caller's part of the places.
struct Share {
    free: Arc<Semaphore>,
    /// How many of the caller's transfers have a place or wait for one.
    transfers: usize,
}

impl Places {
    /// As many as `setting` says, `most`. `request_timeout` is how long a
    /// request may take. A transfer waits for half of it at most, so that it
    /// is told why it got no place, and one that got one has time left.
    pub(crate) fn new(
        setting: &'static str,
        most: NonZeroUsize,
        request_timeout: Duration,
    ) -> Self {
        Self(Arc::new(Inner {
            setting,
            most: most.get(),
            patience: WAIT.min(request_timeout / 2),
            free: Arc::new(Semaphore::new(most.get())),
            callers: Mutex::default(),
            logged: Mutex::default(),
        }))
    }

    /// A place for a transfer of `actor`'s, as soon as one is free.
    pub(crate) async fn take(&self, actor: &Actor) -> Result<Place, Refused> {
        let deadline = Instant::now() + self.0.patience;
        let caller = Caller::enter(&self.0, Who::is(actor));
        // Their own first: those who wait for that hold no place meanwhile.
        let own = timeout_at(deadline, caller.free.clone().acquire_owned())
            .await
            .map_err(|_| Refused::TooMany)?;
        let place = timeout_at(deadline, self.0.free.clone().acquire_owned())
            .await
            .map_err(|_| Refused::Full {
                logged: self.0.log_that_it_is_full(),
            })?;
        let never_closed = "nothing closes it";
        Ok(Place {
            _place: place.expect(never_closed),
            _own: own.expect(never_closed),
            _caller: caller,
        })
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
                "a transfer was refused with 503, since this process carries as many as it may, \
                 {} ({}); others that are refused in the next {LOG_EVERY:?} are not logged",
                self.most,
                self.setting
            );
        }
        due
    }
}

/// A transfer's place, for as long as this is kept.
pub(crate) struct Place {
    _place: OwnedSemaphorePermit,
    _own: OwnedSemaphorePermit,
    _caller: Caller,
}

/// Keeps a caller among the callers for as long as one of their transfers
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
            transfers: 0,
        });
        share.transfers += 1;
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
            share.transfers -= 1;
            if share.transfers == 0 {
                callers.remove(&self.who);
            }
        }
    }
}

/// Why a transfer got no place.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The caller has as many as one caller may.
    TooMany,
    /// The process has as many as it may.
    Full { logged: bool },
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Self::TooMany => ApiError(AppError::too_many_requests(
                "files.too_many_transfers",
                "you have as many transfers under way as one caller may: try again once one of \
                 them has ended",
                WAIT,
            ))
            .into_response(),
            Self::Full { logged } => {
                let mut response = problem(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "files.at_capacity",
                    "this server carries as many transfers as it may: try again in a moment",
                );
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
    use std::{collections::HashSet, io, pin::pin};

    use axum::body::to_bytes;
    use futures_util::FutureExt as _;
    use kernel::testing::TracedErrors;
    use serde_json::Value;
    use tokio::time::advance;

    use super::*;

    const ADA: Actor = Actor::user(Uuid::from_u128(1));
    const BOB: Actor = Actor::user(Uuid::from_u128(2));
    const CYD: Actor = Actor::user(Uuid::from_u128(3));
    const DAN: Actor = Actor::user(Uuid::from_u128(4));

    fn places(most: usize) -> Places {
        places_where_a_request_may_take(Duration::from_secs(30), most)
    }

    fn places_where_a_request_may_take(request_timeout: Duration, most: usize) -> Places {
        let most = NonZeroUsize::new(most).expect("it is not 0");
        Places::new("FILES_MAX_UPLOADS", most, request_timeout)
    }

    /// The place that `caller` gets without a wait.
    async fn at_once(places: &Places, caller: &Actor) -> Place {
        let place = places.take(caller).now_or_never().expect("it is free");
        place.expect("nothing refuses it")
    }

    /// Why `caller` gets no place, after how long.
    async fn refused(places: &Places, caller: &Actor) -> (Refused, Duration) {
        let started = Instant::now();
        let refused = places.take(caller).await.err();
        (refused.expect("none is free"), started.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_caller_has_a_quarter_of_the_places_at_most_and_one_at_least() {
        for (most, share) in [(1, 1), (3, 1), (4, 1), (7, 1), (8, 2), (24, 6)] {
            let places = places(most);
            let mut held = Vec::new();
            for _ in 0..share {
                held.push(at_once(&places, &ADA).await);
            }

            assert_eq!(refused(&places, &ADA).await, (Refused::TooMany, WAIT));

            // What is left is for the others.
            for other in 0..most - share {
                let other = Actor::user(Uuid::from_u128(100 + other as u128));
                held.push(at_once(&places, &other).await);
            }
            let full = Refused::Full { logged: true };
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
            assert_eq!(refused(&places, &ADA).await, (Refused::TooMany, wait));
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

    #[test]
    fn callers_count_by_who_they_are_or_else_by_where_they_call_from() {
        let at = |caller: Actor, address: &str| {
            caller.with_source_ip(address.parse().expect("an address"))
        };
        let from = |address| at(Actor::anonymous(), address);

        for (one, same) in [
            (at(ADA, "192.0.2.1"), at(ADA, "192.0.2.2")),
            (from("192.0.2.1"), from("::ffff:192.0.2.1")),
            (
                from("2001:db8:0:1::1"),
                from("2001:db8:0:1:ffff:ffff:ffff:ffff"),
            ),
        ] {
            assert_eq!(Who::is(&one), Who::is(&same));
        }

        let others = [
            at(ADA, "192.0.2.1"),
            at(BOB, "192.0.2.1"),
            Actor::service_account(Uuid::from_u128(5)),
            from("192.0.2.1"),
            from("192.0.2.2"),
            from("2001:db8:0:1::1"),
            from("2001:db8:0:2::1"),
            Actor::anonymous(),
        ];
        let apart: HashSet<Who> = others.iter().map(Who::is).collect();
        assert_eq!(apart.len(), others.len(), "{apart:?}");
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

        let full = Refused::Full { logged: true };
        assert_eq!(adas_next.await.err(), Some(full));
        assert_eq!(started.elapsed(), WAIT);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_kept_of_a_caller_with_no_transfer() {
        let places = places(1);
        let adas = at_once(&places, &ADA).await;
        assert_eq!(refused(&places, &ADA).await.0, Refused::TooMany);
        let full = Refused::Full { logged: true };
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
        for (refused, status, code) in [
            (
                Refused::TooMany,
                StatusCode::TOO_MANY_REQUESTS,
                "files.too_many_transfers",
            ),
            (
                Refused::Full { logged: true },
                StatusCode::SERVICE_UNAVAILABLE,
                "files.at_capacity",
            ),
        ] {
            let response = refused.into_response();

            assert_eq!(response.status(), status);
            assert_eq!(response.headers()[header::RETRY_AFTER], "5");
            let body = to_bytes(response.into_body(), 1024).await.unwrap();
            let problem: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(problem["code"], code);
        }
    }

    #[test]
    fn the_server_logs_no_refusal_that_is_not_logged_here() {
        for logged in [true, false] {
            let response = Refused::Full { logged }.into_response();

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
            assert_eq!(cyds.0, Refused::Full { logged: true });
            assert_eq!(dans.0, Refused::Full { logged: false });
            let lines = log.lines();
            assert_eq!(lines.len(), refusals, "{lines:#?}");
            let last = lines.last().expect("there is one");
            assert!(last.contains("WARN") && last.contains("as it may, 2 (FILES_MAX_UPLOADS)"));
        }
    }
}
