//! The counts of attempts ([`AttemptLimiter`], ADR 0038): in Redis
//! ([`RedisAttemptLimiter`]) or in Postgres ([`PgAttemptLimiter`]), either of
//! which every instance of the server shares, or in this process's memory
//! ([`InMemoryAttemptLimiter`]).

mod postgres;

use std::{
    collections::HashMap,
    num::NonZeroU32,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use identity_domain::{
    Attempt, AttemptFlow, AttemptKey, AttemptKeys, AttemptLimit, AttemptLimiter, Limit,
};
use kernel::{AppError, TimeDelta};
use platform::cache::{RedisCache, Unchecked};
use uuid::Uuid;

pub use postgres::PgAttemptLimiter;

/// A window in whole milliseconds, at least one.
fn millis(window: TimeDelta) -> u64 {
    u64::try_from(window.num_milliseconds()).unwrap_or(0).max(1)
}

/// A wait of `millis`, at least one millisecond.
fn wait(millis: u64) -> TimeDelta {
    TimeDelta::milliseconds(i64::try_from(millis).unwrap_or(i64::MAX).max(1))
}

/// The refusal of an attempt that must wait for `left`.
fn refused_for(left: Duration) -> Attempt {
    Attempt::Refused {
        retry_after: wait(u64::try_from(left.as_millis()).unwrap_or(u64::MAX)),
    }
}

/// How long the count that [`RedisAttemptLimiter::check`] makes lasts, or
/// [`PgAttemptLimiter::check`]: a second. It is written as any count is.
const CHECK_WINDOW: TimeDelta = TimeDelta::seconds(1);

/// A key's count, and when its window ends.
#[derive(Debug, Clone, Copy)]
struct Window {
    count: u32,
    ends: Instant,
}

#[derive(Debug, Default)]
struct Windows {
    open: HashMap<AttemptKey, Window>,
    /// How many keys there may be before the closed windows are dropped.
    prune_at: usize,
    /// How many keys there may be at all, when there is a most.
    most: Option<usize>,
}

impl Windows {
    /// The fewest keys worth scanning for closed windows.
    const MIN_PRUNE: usize = 1024;

    /// The key's window, if it is still open at `now`.
    fn get(&self, key: &AttemptKey, now: Instant) -> Option<Window> {
        self.open
            .get(key)
            .copied()
            .filter(|window| window.ends > now)
    }

    /// How long until `limit`'s key allows an attempt again, if it has made
    /// its most.
    fn left(&self, limit: &AttemptLimit, now: Instant) -> Option<Duration> {
        self.get(&limit.key, now)
            .filter(|window| window.count >= limit.limit.max.get())
            .map(|window| window.ends - now)
    }

    /// Drops the closed windows once there are twice as many keys as after
    /// the last time, or the most there may be: a scan costs, spread over
    /// the attempts that grew the map, a constant amount each. So when
    /// there are the most there may be, and more than half are open, the
    /// scan drops them all, or the next one would come too soon. Returns
    /// how many were open then.
    fn prune(&mut self, now: Instant) -> Option<usize> {
        let most = self.most.unwrap_or(usize::MAX);
        let held = self.open.len();
        if held < self.prune_at.max(Self::MIN_PRUNE).min(most) {
            return None;
        }
        self.open.retain(|_, window| window.ends > now);
        let open = self.open.len();
        let full = held >= most && open > most / 2;
        if full {
            self.open.clear();
        }
        self.prune_at = self.open.len() * 2;
        full.then_some(open)
    }
}

/// The windows behind `lock`. A panic while it was held cannot leave one
/// half written, so a poisoned lock is still safe to use.
fn lock(windows: &Mutex<Windows>) -> MutexGuard<'_, Windows> {
    windows.lock().unwrap_or_else(PoisonError::into_inner)
}

/// [`AttemptLimiter`] in this process's memory, for tests, and for limits on
/// requests where there is no cache server. Each instance counts on its own:
/// with more than one, a caller gets each limit once per instance.
///
/// A restart forgets every count. Windows that have closed are forgotten
/// as the map grows. By default, nothing else is, so the counts take as
/// much memory as there are keys tried in a window; see
/// [`holding_at_most`](Self::holding_at_most).
#[derive(Debug, Clone, Default)]
pub struct InMemoryAttemptLimiter {
    windows: Arc<Mutex<Windows>>,
}

impl InMemoryAttemptLimiter {
    /// The same, in a bounded amount of memory: it holds `most` counts, of
    /// 65 to 130 bytes each, and no more than the last attempt adds to
    /// them. When it is full, and more than half of its counts are of
    /// windows still open, it forgets them all, and each key starts again:
    /// a WARN says so.
    ///
    /// For counts that anyone can add at little cost, such as those of
    /// requests by address. Whoever fills it has as many addresses, and may
    /// try as often as all of them together anyway.
    pub fn holding_at_most(most: usize) -> Self {
        Self {
            windows: Arc::new(Mutex::new(Windows {
                most: Some(most),
                ..Windows::default()
            })),
        }
    }
}

#[async_trait]
impl AttemptLimiter for InMemoryAttemptLimiter {
    async fn attempt(
        &self,
        _flow: AttemptFlow,
        limits: &[AttemptLimit],
    ) -> Result<Attempt, AppError> {
        let mut windows = lock(&self.windows);
        let now = Instant::now();
        if let Some(open) = windows.prune(now) {
            tracing::warn!(
                open,
                most = windows.most,
                "the counts kept in memory are full, so each starts again: more callers came in \
                 one window than they have room for"
            );
        }
        let full = limits
            .iter()
            .filter_map(|limit| windows.left(limit, now))
            .max();
        if let Some(left) = full {
            return Ok(refused_for(left));
        }
        for limit in limits {
            let opened = Window {
                count: 0,
                ends: now + Duration::from_millis(millis(limit.limit.window)),
            };
            let window = windows.get(&limit.key, now).unwrap_or(opened);
            windows.open.insert(
                limit.key,
                Window {
                    count: window.count.saturating_add(1),
                    ..window
                },
            );
        }
        Ok(Attempt::Allowed)
    }

    async fn delete_ended(&self, _limit: u32) -> Result<u64, AppError> {
        Ok(0)
    }
}

/// Checks every key, then counts the attempt against each, or against
/// none: one script, which Redis runs alone, so that attempts made
/// together on any instance are never allowed past a limit.
///
/// `KEYS[i]` counts attempts, `ARGV[2i - 1]` is its most and `ARGV[2i]`
/// its window in milliseconds. Returns 0 when the attempt is allowed, or
/// else the milliseconds until every full key allows one again. A key
/// without an expiry, which only a hand could make, gets one: no count
/// lasts for good.
const ATTEMPT: &str = r"
local wait = 0
for i, key in ipairs(KEYS) do
  local count = tonumber(redis.call('GET', key) or '0')
  if count >= tonumber(ARGV[2 * i - 1]) then
    local left = redis.call('PTTL', key)
    if left < 0 then
      left = tonumber(ARGV[2 * i])
      redis.call('PEXPIRE', key, left)
    end
    -- Zero is a live key on its last millisecond, not an allowed attempt.
    -- Keep its expiry as it is; only the returned wait needs to be positive.
    wait = math.max(wait, left, 1)
  end
end
if wait > 0 then
  return wait
end
for i, key in ipairs(KEYS) do
  redis.call('INCR', key)
  if redis.call('PTTL', key) < 0 then
    redis.call('PEXPIRE', key, ARGV[2 * i])
  end
end
return 0
";

/// [`AttemptLimiter`] in Redis, or a service that speaks its protocol and
/// runs Lua scripts, which every instance of the server shares: one key
/// per count, `identity:attempts:<hex>`, holding the count and expiring
/// with its window. The hex is the [`AttemptKey`], a keyed hash: the
/// server holds no email or address.
///
/// It runs its commands through a [`RedisCache`] built on the server's
/// writer, as the list of revoked tokens does: within its timeout, and
/// failing at once while it pauses after a failure. An error is an error,
/// never an allowed attempt: when the counts cannot be had, the flows they
/// limit fail (ADR 0038).
///
/// A count lost early, by an eviction or a server that lost its data,
/// only lets its key try again sooner, so the server may evict, unlike
/// the list of revoked tokens; with `noeviction`, a server out of memory
/// refuses new counts, and the flows fail until it has room.
///
/// The script, `ATTEMPT`, runs through `EVAL`, so the server must allow
/// `EVAL`, and the `GET`, `INCR`, `PTTL` and `PEXPIRE` that it runs, on
/// the counts' keys. As `serve` and `work` start, where this server keeps
/// the accounts and a limit on attempts is on, `framework` runs it once, and
/// stops them when the server refuses it ([`RedisAttemptLimiter::check`]).
///
/// An attempt whose answer alone was lost, with the connection, is sent
/// again, and so counts twice ([`RedisCache`]).
///
/// `framework` counts requests with one of its own too, once a limit on them
/// is on, under `server:requests:<hex>` (ADR 0084): `serve` runs the script
/// there as it starts, and stops when the server refuses it. A
/// [`RememberingAttemptLimiter`] asks that one.
#[derive(Debug, Clone)]
pub struct RedisAttemptLimiter {
    server: RedisCache,
    prefix: String,
}

impl RedisAttemptLimiter {
    /// `server` should be built on the writer alone, as
    /// `platform::resources::ModuleResources::cache_server` is.
    pub fn new(server: RedisCache) -> Self {
        Self::with_prefix(server, "identity:attempts")
    }

    /// The same, with keys that start with `prefix`: counts of their own on
    /// a server that another one uses, such as the requests' in `framework`,
    /// or each test's.
    pub fn with_prefix(server: RedisCache, prefix: impl Into<String>) -> Self {
        Self {
            server,
            prefix: prefix.into(),
        }
    }

    /// Runs the script that counts attempts once, as an attempt runs it,
    /// on one key of the kind that the counts use, `<prefix>:<hex>`,
    /// `identity:attempts:<hex>` in `framework`: a keyed hash under a key of
    /// its own, which no caller's attempts are counted by, allowed one
    /// attempt in a window of a second, outside the pause after failures.
    /// So it runs each command of the script, and its count expires within
    /// a second. `serve` and `work` call it as they start, where this server
    /// keeps the accounts and a limit on attempts is on, the only places
    /// where a flow counts attempts, so that a server that refuses `EVAL`, a
    /// command that the script runs, or the counts' keys, as an ACL may,
    /// stops them there, rather than fails each sign-in, sign-up, request
    /// for a link and request for a token later. `serve` calls it for the
    /// requests' counts too, `server:requests:<hex>`, once a limit on
    /// requests is on, whoever keeps the accounts.
    /// A server that does not answer is no refusal. It writes no other key.
    ///
    /// A server stops a script at the first command that it refuses, and
    /// keeps what the script wrote before: one that refuses `PTTL` or
    /// `PEXPIRE` keeps the count without an expiry. So after a refusal,
    /// the check deletes its count, where the server lets it.
    pub async fn check(&self) -> Result<(), Unchecked> {
        let key = AttemptKeys::derived_from(Uuid::now_v7().as_bytes())
            .principal(AttemptFlow::SignIn, Uuid::now_v7());
        let limit = AttemptLimit {
            key,
            limit: Limit {
                max: NonZeroU32::MIN,
                window: CHECK_WINDOW,
            },
        };
        let checked = self.server.check::<()>(self.count(&[limit])).await;
        if let Err(Unchecked::Refused { .. }) = checked {
            let mut forget = redis::cmd("DEL");
            forget.arg(self.key(&key));
            // What the server answers changes nothing: the refusal is
            // what the check reports.
            let _ = self.server.check::<()>(forget).await;
        }
        checked
    }

    /// The key that counts the attempts of `key`.
    fn key(&self, key: &AttemptKey) -> String {
        format!("{}:{}", self.prefix, key.to_hex())
    }

    /// The command that checks and counts an attempt against `limits`: the
    /// same for an attempt and for the check.
    fn count(&self, limits: &[AttemptLimit]) -> redis::Cmd {
        let mut command = redis::cmd("EVAL");
        command.arg(ATTEMPT).arg(limits.len());
        for limit in limits {
            command.arg(self.key(&limit.key));
        }
        for limit in limits {
            command
                .arg(limit.limit.max.get())
                .arg(millis(limit.limit.window));
        }
        command
    }
}

/// What the attempt script answers: how long to wait, in milliseconds, or 0.
fn answered(left: i64) -> Result<Attempt, AppError> {
    match u64::try_from(left) {
        Ok(0) => Ok(Attempt::Allowed),
        Ok(left) => Ok(Attempt::Refused {
            retry_after: wait(left),
        }),
        Err(_) => Err(AppError::internal(format!(
            "the attempt script answered {left}, not a wait"
        ))),
    }
}

#[async_trait]
impl AttemptLimiter for RedisAttemptLimiter {
    async fn attempt(
        &self,
        flow: AttemptFlow,
        limits: &[AttemptLimit],
    ) -> Result<Attempt, AppError> {
        self.attempt_then(flow, limits, Box::new(|_| ())).await
    }

    async fn delete_ended(&self, _limit: u32) -> Result<u64, AppError> {
        Ok(0)
    }
}

/// What is to follow from an attempt, given those of its limits whose keys
/// were full, each with how long it stays so: none where it was allowed.
type Then = Box<dyn FnOnce(&[(AttemptLimit, TimeDelta)]) + Send>;

/// An [`AttemptLimiter`] that [`RememberingAttemptLimiter`] can ask.
#[async_trait]
pub trait AttemptThen: AttemptLimiter {
    /// Makes an [`attempt`](AttemptLimiter::attempt), and calls `then` with
    /// the limits that refused it, unless it fails: once it is counted, even
    /// when whoever made it no longer waits. One that cannot tell which of
    /// several limits refused it names none.
    ///
    /// So one that waits for an answer has to do this itself. It is done
    /// here for one that answers at once, as in memory: nobody leaves before.
    async fn attempt_then(
        &self,
        flow: AttemptFlow,
        limits: &[AttemptLimit],
        then: Then,
    ) -> Result<Attempt, AppError> {
        let attempt = self.attempt(flow, limits).await?;
        then(the_only_one_full(limits, attempt).as_slice());
        Ok(attempt)
    }
}

/// The limit that refused `attempt`, where it was held to one alone.
fn the_only_one_full(
    limits: &[AttemptLimit],
    attempt: Attempt,
) -> Option<(AttemptLimit, TimeDelta)> {
    match (limits, attempt) {
        (&[limit], Attempt::Refused { retry_after }) => Some((limit, retry_after)),
        _ => None,
    }
}

impl AttemptThen for InMemoryAttemptLimiter {}

#[async_trait]
impl AttemptThen for RedisAttemptLimiter {
    async fn attempt_then(
        &self,
        _flow: AttemptFlow,
        limits: &[AttemptLimit],
        then: Then,
    ) -> Result<Attempt, AppError> {
        if limits.is_empty() {
            then(&[]);
            return Ok(Attempt::Allowed);
        }
        let held_to = limits.to_vec();
        let counted = move |left: Result<i64, AppError>| {
            let attempt = answered(left?)?;
            then(the_only_one_full(&held_to, attempt).as_slice());
            Ok(attempt)
        };
        self.server
            .command_then(self.count(limits), counted)
            .await?
    }
}

/// [`AttemptLimiter`] that asks another, such as a [`RedisAttemptLimiter`],
/// and remembers in this process's memory the keys that it refused. Until
/// its window ends, such a key is refused here, and the other is not asked
/// about it again.
///
/// So past its limit, a caller costs the other nothing more, however much
/// it sends. For counts that anyone can add to as they like, such as those
/// of requests: every key's attempts wait in one line for the connection to
/// Redis, so enough of one caller's would hold up everyone else's, and one
/// that got no answer in time would pause them all ([`RedisCache`]). In
/// Postgres, each would wait for the row of its key with a connection of the
/// pool that every request shares ([`PgAttemptLimiter`]).
///
/// A caller that hangs up before each answer is remembered too
/// ([`AttemptThen`]).
///
/// It remembers `most` keys at most, of 65 to 130 bytes each. When it holds
/// that many, and more than half of their windows are still open, it
/// forgets them all, and asks about each again. It does not remember a
/// refusal against several limits where the other cannot say which of their
/// keys were full. An attempt against several, one of which is remembered,
/// is told to wait for that one alone: another may be full for longer. A key
/// whose count the other loses stays refused here until its window would
/// have ended.
#[derive(Debug)]
pub struct RememberingAttemptLimiter<L> {
    limiter: L,
    /// The keys that it refused, each as a window that has had its most
    /// attempts.
    full: Arc<Mutex<Windows>>,
}

impl<L: AttemptThen> RememberingAttemptLimiter<L> {
    /// Asks `limiter`, and remembers `most` keys that it refused.
    pub fn new(limiter: L, most: usize) -> Self {
        let full = Windows {
            most: Some(most),
            ..Windows::default()
        };
        Self {
            limiter,
            full: Arc::new(Mutex::new(full)),
        }
    }
}

#[async_trait]
impl<L: AttemptThen> AttemptLimiter for RememberingAttemptLimiter<L> {
    async fn attempt(
        &self,
        flow: AttemptFlow,
        limits: &[AttemptLimit],
    ) -> Result<Attempt, AppError> {
        // Counted from before it asks, a window never ends later here than
        // there.
        let asked = {
            let full = lock(&self.full);
            let now = Instant::now();
            let left = limits.iter().filter_map(|limit| full.left(limit, now));
            if let Some(left) = left.max() {
                return Ok(refused_for(left));
            }
            now
        };
        let full = Arc::clone(&self.full);
        let remember = move |refused: &[(AttemptLimit, TimeDelta)]| {
            for (limit, retry_after) in refused {
                let mut full = lock(&full);
                // Those that it drops for want of room are asked about again.
                let _ = full.prune(Instant::now());
                full.open.insert(
                    limit.key,
                    Window {
                        count: limit.limit.max.get(),
                        ends: asked + Duration::from_millis(millis(*retry_after)),
                    },
                );
            }
        };
        self.limiter
            .attempt_then(flow, limits, Box::new(remember))
            .await
    }

    async fn delete_ended(&self, limit: u32) -> Result<u64, AppError> {
        self.limiter.delete_ended(limit).await
    }
}

#[cfg(test)]
mod tests {
    use std::{
        num::NonZeroU32,
        sync::{
            LazyLock,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
    };

    use identity_domain::{AttemptKeys, Limit};
    use uuid::Uuid;

    use super::*;

    // The tests are in a module named after the integration whose service
    // they need, which CI selects them by (xtask/src/integrations.rs).
    mod redis {
        use super::*;

        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379; run with --include-ignored"]
        async fn a_full_key_with_zero_ttl_refuses_without_changing_the_window() {
            let connection =
                platform::cache::patient_redis_connection("redis://localhost:6379").unwrap();
            let cache = RedisCache::new("attempt script test", connection.clone(), connection);
            // Simulate the last millisecond deterministically; a real key may
            // expire before the script sees it. Any write fails the check.
            let script = format!(
                r"
local redis = {{ call = function(command)
  if command == 'GET' then return '1' end
  if command == 'PTTL' then return 0 end
  error('unexpected write: ' .. command)
end }}
{ATTEMPT}"
            );
            // `::redis`, the crate: inside this module, `redis` is the module.
            let mut command = ::redis::cmd("EVAL");
            command
                .arg(script)
                .arg(1)
                .arg("test:attempts")
                .arg(1)
                .arg(1000);

            let retry_after_ms: i64 = cache.command(command).await.unwrap();
            assert_eq!(retry_after_ms, 1);
        }
    }

    #[test]
    fn a_caller_held_up_at_the_lock_waits_no_longer_than_a_window() {
        let limiter = InMemoryAttemptLimiter::default();
        let window = TimeDelta::seconds(10);
        let limit = AttemptLimit {
            key: AttemptKeys::derived_from(b"a secret").principal(AttemptFlow::SignIn, Uuid::nil()),
            limit: Limit {
                max: NonZeroU32::MIN,
                window,
            },
        };
        let mut windows = limiter.windows.lock().unwrap();
        let held_up = {
            let limiter = limiter.clone();
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(limiter.attempt(AttemptFlow::SignIn, &[limit]))
            })
        };
        // Meanwhile, another attempt gets the lock first, and fills a window
        // that it opens now.
        std::thread::sleep(Duration::from_millis(200));
        windows.open.insert(
            limit.key,
            Window {
                count: 1,
                ends: Instant::now() + Duration::from_secs(10),
            },
        );
        drop(windows);

        let attempt = held_up.join().unwrap().unwrap();

        assert!(
            matches!(attempt, Attempt::Refused { retry_after } if retry_after <= window),
            "the wait counts from when the windows are read: {attempt:?}"
        );
    }

    #[tokio::test]
    async fn closed_windows_are_forgotten_as_the_map_grows() {
        let limiter = InMemoryAttemptLimiter::default();
        let keys = AttemptKeys::derived_from(b"a secret");
        let brief = |n: u128| AttemptLimit {
            key: keys.principal(AttemptFlow::SignIn, Uuid::from_u128(n)),
            limit: Limit {
                max: NonZeroU32::MIN,
                window: TimeDelta::milliseconds(1),
            },
        };
        for n in 0..1024 {
            limiter
                .attempt(AttemptFlow::SignIn, &[brief(n)])
                .await
                .unwrap();
        }
        tokio::time::sleep(Duration::from_millis(5)).await;

        limiter
            .attempt(AttemptFlow::SignIn, &[brief(1024)])
            .await
            .unwrap();

        let windows = limiter.windows.lock().unwrap();
        assert_eq!(windows.open.len(), 1);
        assert_eq!(windows.prune_at, 0, "the next scan waits for 1024 keys");
    }

    #[tokio::test]
    async fn a_store_with_a_most_never_holds_more_and_starts_again_when_full_of_open_windows() {
        let limiter = InMemoryAttemptLimiter::holding_at_most(100);
        let keys = AttemptKeys::random();
        let limit = |n: u128, window| AttemptLimit {
            key: keys.principal(AttemptFlow::SignIn, Uuid::from_u128(n)),
            limit: Limit {
                max: NonZeroU32::MIN,
                window,
            },
        };
        let attempt = async |n, window| {
            limiter
                .attempt(AttemptFlow::SignIn, &[limit(n, window)])
                .await
                .unwrap()
        };
        let held = || limiter.windows.lock().unwrap().open.len();
        let (brief, long) = (TimeDelta::milliseconds(1), TimeDelta::hours(1));

        // Half of them open and half closed: the open ones stay.
        for n in 0..50 {
            attempt(n, long).await;
        }
        for n in 50..100 {
            attempt(n, brief).await;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(attempt(100, long).await, Attempt::Allowed);
        assert_eq!(held(), 51, "the closed windows made room");
        assert!(matches!(attempt(0, long).await, Attempt::Refused { .. }));

        // More than half of them open: they all go, and are counted anew.
        for n in 101..150 {
            attempt(n, long).await;
        }
        assert_eq!(held(), 100);
        assert_eq!(attempt(0, long).await, Attempt::Allowed);
        assert_eq!(held(), 1);
        for n in 0..1000 {
            attempt(n, long).await;
            assert!(held() <= 100);
        }
    }

    #[tokio::test]
    async fn a_store_with_a_most_starts_no_count_again_before_it_is_full() {
        // The scans on the way there, at 1024 and 2048 keys, find them all
        // open, and at the second, that is more than half of the most.
        let most = 3 * Windows::MIN_PRUNE;
        let limiter = InMemoryAttemptLimiter::holding_at_most(most);
        let keys = AttemptKeys::random();
        let attempt = async |n: usize| {
            let limit = AttemptLimit {
                key: keys.principal(AttemptFlow::SignIn, Uuid::from_u128(n as u128)),
                limit: Limit {
                    max: NonZeroU32::MIN,
                    window: TimeDelta::hours(1),
                },
            };
            limiter
                .attempt(AttemptFlow::SignIn, &[limit])
                .await
                .unwrap()
        };
        let held = || limiter.windows.lock().unwrap().open.len();

        for n in 0..most - 1 {
            assert_eq!(attempt(n).await, Attempt::Allowed);
        }
        assert!(matches!(attempt(0).await, Attempt::Refused { .. }));
        assert_eq!(attempt(most - 1).await, Attempt::Allowed);
        assert_eq!(held(), most);

        assert_eq!(attempt(0).await, Attempt::Allowed, "full, it starts again");
        assert_eq!(held(), 1);
    }

    /// Counts in memory, unless it is down, and how often it is asked.
    #[derive(Default)]
    struct Asked {
        counts: InMemoryAttemptLimiter,
        down: AtomicBool,
        times: AtomicUsize,
    }

    #[async_trait]
    impl AttemptLimiter for Asked {
        async fn attempt(
            &self,
            flow: AttemptFlow,
            limits: &[AttemptLimit],
        ) -> Result<Attempt, AppError> {
            self.times.fetch_add(1, Ordering::Relaxed);
            if self.down.load(Ordering::Relaxed) {
                return Err(AppError::internal("down"));
            }
            self.counts.attempt(flow, limits).await
        }

        async fn delete_ended(&self, limit: u32) -> Result<u64, AppError> {
            self.counts.delete_ended(limit).await
        }
    }

    impl AttemptThen for Asked {}

    /// `max` requests a minute for a caller of its own for each `n`.
    fn a_minute(n: u128, max: u32) -> AttemptLimit {
        static KEYS: LazyLock<AttemptKeys> = LazyLock::new(AttemptKeys::random);
        AttemptLimit {
            key: KEYS.requests_by("default", Uuid::from_u128(n)),
            limit: Limit {
                max: NonZeroU32::new(max).unwrap(),
                window: TimeDelta::minutes(1),
            },
        }
    }

    /// What `limiter` answers a request against `limit`: whether it is
    /// allowed, or nothing when it cannot be counted.
    async fn allowed(limiter: &dyn AttemptLimiter, limit: AttemptLimit) -> Option<bool> {
        match limiter.attempt(AttemptFlow::Request, &[limit]).await {
            Ok(Attempt::Allowed) => Some(true),
            Ok(Attempt::Refused { retry_after }) => {
                assert!(retry_after > TimeDelta::zero() && retry_after <= limit.limit.window);
                Some(false)
            }
            Err(_) => None,
        }
    }

    #[tokio::test]
    async fn a_key_that_was_refused_is_not_asked_about_again() {
        let limiter = RememberingAttemptLimiter::new(Asked::default(), 10);
        let asked = || limiter.limiter.times.load(Ordering::Relaxed);
        for _ in 0..3 {
            assert_eq!(allowed(&limiter, a_minute(1, 3)).await, Some(true));
        }

        for _ in 0..100 {
            assert_eq!(allowed(&limiter, a_minute(1, 3)).await, Some(false));
        }
        assert_eq!(asked(), 4, "three were allowed, and the first was refused");

        // A caller within its limit is asked about, and so is a higher one.
        assert_eq!(allowed(&limiter, a_minute(2, 3)).await, Some(true));
        assert_eq!(allowed(&limiter, a_minute(1, 4)).await, Some(true));
        assert_eq!(asked(), 6);

        // It stays refused while the other fails.
        limiter.limiter.down.store(true, Ordering::Relaxed);
        assert_eq!(allowed(&limiter, a_minute(1, 3)).await, Some(false));
        assert_eq!(allowed(&limiter, a_minute(2, 3)).await, None);
    }

    #[tokio::test]
    async fn no_more_refused_keys_are_remembered_than_the_most() {
        let limiter = RememberingAttemptLimiter::new(Asked::default(), 10);
        for n in 0..100 {
            assert_eq!(allowed(&limiter, a_minute(n, 1)).await, Some(true));
            assert_eq!(allowed(&limiter, a_minute(n, 1)).await, Some(false));
            assert!(lock(&limiter.full).open.len() <= 10);
        }

        for n in 0..100 {
            assert_eq!(allowed(&limiter, a_minute(n, 1)).await, Some(false));
        }
    }

    #[tokio::test]
    async fn a_refusal_that_ended_before_its_answer_came_is_not_remembered() {
        /// Answers late that an attempt must wait for less than that took.
        struct Late;

        #[async_trait]
        impl AttemptLimiter for Late {
            async fn attempt(
                &self,
                _flow: AttemptFlow,
                _limits: &[AttemptLimit],
            ) -> Result<Attempt, AppError> {
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(refused_for(Duration::from_millis(50)))
            }

            async fn delete_ended(&self, _: u32) -> Result<u64, AppError> {
                unreachable!("it is asked for an attempt alone")
            }
        }
        impl AttemptThen for Late {}
        let limiter = RememberingAttemptLimiter::new(Late, 10);
        assert_eq!(allowed(&limiter, a_minute(1, 1)).await, Some(false));

        let full = lock(&limiter.full);
        assert_eq!(full.left(&a_minute(1, 1), Instant::now()), None);
    }
}
