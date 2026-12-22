//! Caches: the [`Cache`] port, kept in this process's memory
//! ([`MemoryCache`]) or in Redis and the services that speak its protocol
//! ([`RedisCache`]).

use std::{
    collections::HashMap,
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use kernel::AppError;
use redis::{
    Cmd, FromRedisValue, RedisError,
    aio::{ConnectionManager, ConnectionManagerConfig},
};

/// Bytes under string keys, each kept for a time to live.
///
/// A cache may forget anything at any time: an entry expires, is evicted to
/// make room, or the server restarts or cannot be reached. Keep in it only
/// what can be found again, and treat an error like a miss: an adapter that
/// caches must still answer when its cache does not.
///
/// A cache may also answer with an older value for a moment: a [`RedisCache`]
/// that reads from a replica can return the value that a `set` or a
/// `delete` has just replaced. Cache only entries that never change once
/// set, or whose value may be that old for up to their time to live.
///
/// Every adapter passes the same contract, `shared/platform/tests/cache.rs`.
#[async_trait]
pub trait Cache: Send + Sync {
    /// The value under `key`, if it is there and has not expired.
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError>;

    /// Keeps `value` under `key` for `ttl`, replacing any value and time to
    /// live it had. `ttl` is taken to be at least a millisecond and at most
    /// [`MAX_TTL`].
    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError>;

    /// Forgets `key`. Forgetting a missing key is fine.
    async fn delete(&self, key: &str) -> Result<(), AppError>;
}

/// The longest an entry is kept: a year.
pub const MAX_TTL: Duration = Duration::from_secs(365 * 24 * 60 * 60);

fn clamp(ttl: Duration) -> Duration {
    ttl.clamp(Duration::from_millis(1), MAX_TTL)
}

/// A [`Cache`] in this process's memory. Nothing to run, but each instance
/// of the server has its own, and it is empty after a restart: use it for
/// entries that never go stale, or that may differ between instances for
/// up to their time to live.
///
/// It holds at most its capacity. When full, it drops the expired entries,
/// then the entry closest to expiring.
pub struct MemoryCache {
    entries: Mutex<HashMap<String, Entry>>,
    capacity: usize,
}

struct Entry {
    value: Vec<u8>,
    expires_at: Instant,
}

impl MemoryCache {
    pub const DEFAULT_CAPACITY: usize = 10_000;

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Mutex::default(),
            capacity: capacity.max(1),
        }
    }

    /// A panic while the lock was held cannot leave an entry half written,
    /// so a poisoned lock is still safe to use.
    fn entries(&self) -> MutexGuard<'_, HashMap<String, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for MemoryCache {
    fn default() -> Self {
        Self::with_capacity(Self::DEFAULT_CAPACITY)
    }
}

/// Written by hand: the values are not for logs.
impl fmt::Debug for MemoryCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryCache")
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Cache for MemoryCache {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        let mut entries = self.entries();
        match entries.get(key) {
            Some(entry) if entry.expires_at > Instant::now() => Ok(Some(entry.value.clone())),
            Some(_) => {
                entries.remove(key);
                Ok(None)
            }
            None => Ok(None),
        }
    }

    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
        let now = Instant::now();
        let mut entries = self.entries();
        if !entries.contains_key(key) && entries.len() >= self.capacity {
            entries.retain(|_, entry| entry.expires_at > now);
            if entries.len() >= self.capacity
                && let Some(soonest) = entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires_at)
                    .map(|(key, _)| key.clone())
            {
                entries.remove(&soonest);
            }
        }
        entries.insert(
            key.to_owned(),
            Entry {
                value: value.to_vec(),
                expires_at: now + clamp(ttl),
            },
        );
        Ok(())
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        self.entries().remove(key);
        Ok(())
    }
}

/// A [`Cache`] in Redis, or in a service that speaks its protocol: Valkey,
/// ElastiCache, MemoryDB. Every instance of the server shares it.
///
/// The identity module's cache server, `IDENTITY_CACHE_URL`'s or else
/// `CACHE_URL`'s, must run without cluster mode. Through
/// [`command`](Self::command), the identity module checks its list of
/// revoked tokens with one `MGET` of two or three keys, and counts an
/// attempt with one `EVAL` of a key per limit, two for signing in by
/// default: in cluster mode, a server refuses a command whose keys are in
/// more than one hash slot, with `CROSSSLOT`. So Redis or Valkey, with or
/// without replicas, or an ElastiCache node-based cluster with cluster mode
/// disabled, can keep them, set to `noeviction`; MemoryDB, ElastiCache
/// Serverless and ElastiCache with cluster mode enabled run in cluster
/// mode, and are not supported for it (ADR 0038).
///
/// Reads go to the reader, writes to the writer; they are the same
/// connection unless a replica is configured (`CACHE_READ_URL`). A read
/// from a replica can miss a value set a moment before, which a cache
/// treats as any other miss, or return the value that a `set` or `delete`
/// has just replaced: see [`Cache`] for what may be cached.
///
/// A cache must never be what makes a request slow. A command fails after
/// [`RedisCache::TIMEOUT`]. After a failure, every command fails at once
/// for [`RedisCache::PAUSE`], so that requests do not wait on a server that
/// is down; then one command tries the server, and the others keep failing
/// at once until it answers. An outage is logged when it starts and when it
/// ends.
#[derive(Clone)]
pub struct RedisCache {
    /// Names the server in logs: the variable that set its URL.
    name: Arc<str>,
    writer: ConnectionManager,
    reader: ConnectionManager,
    breaker: Arc<Breaker>,
    /// Where the breaker's time starts.
    started: Instant,
}

impl RedisCache {
    /// The longest a command may take, reconnecting included.
    pub const TIMEOUT: Duration = Duration::from_millis(500);

    /// How long the cache is skipped after a command fails.
    pub const PAUSE: Duration = Duration::from_secs(5);

    /// `name` says which server it is in logs, such as `CACHE_URL`.
    pub fn new(name: &str, writer: ConnectionManager, reader: ConnectionManager) -> Self {
        Self {
            name: name.into(),
            writer,
            reader,
            breaker: Arc::new(Breaker::new(Self::PAUSE)),
            started: Instant::now(),
        }
    }

    fn now(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Runs any command on the writer, as the cache's own commands run:
    /// within [`TIMEOUT`](Self::TIMEOUT), and failing at once during a
    /// [`PAUSE`](Self::PAUSE). For what an adapter keeps in the cache
    /// server that is not a cache, such as the identity module's revoked
    /// tokens: such an adapter treats an error as an error, never as a
    /// miss, and builds this cache on the writer alone, so that it never
    /// reads a replica that has not caught up.
    pub async fn command<T: FromRedisValue>(&self, command: Cmd) -> Result<T, AppError> {
        self.run(&self.writer, command).await
    }

    /// The server's `maxmemory-policy`, such as `noeviction` or
    /// `allkeys-lru`, if it says. Managed services may refuse `CONFIG`,
    /// so this is asked outside the pause after failures: a refusal is no
    /// outage. `None` when the server does not say.
    pub async fn eviction_policy(&self) -> Option<String> {
        let mut command = redis::cmd("CONFIG");
        command.arg("GET").arg("maxmemory-policy");
        let reply = tokio::time::timeout(
            Self::TIMEOUT,
            command.query_async::<Vec<String>>(&mut self.writer.clone()),
        )
        .await
        .ok()?
        .ok()?;
        reply.into_iter().nth(1)
    }

    /// Runs `command` on `connection`, unless the cache is paused.
    async fn run<T: FromRedisValue>(
        &self,
        connection: &ConnectionManager,
        command: Cmd,
    ) -> Result<T, AppError> {
        let probe = match self.breaker.admit(self.now()) {
            Admission::Run => None,
            Admission::Probe(outage) => Some(outage),
            Admission::Skip => {
                return Err(AppError::internal(format!(
                    "the cache at {} is paused after a failure",
                    self.name
                )));
            }
        };
        let outcome = tokio::time::timeout(Self::TIMEOUT, async {
            match command.query_async::<T>(&mut connection.clone()).await {
                // The client connects again after a failure, but it reports
                // a reconnection that failed while the server was down to
                // the next command. So a probe gets a second try.
                Err(_) if probe.is_some() => {
                    command.query_async::<T>(&mut connection.clone()).await
                }
                result => result,
            }
        })
        .await;
        let error = match outcome {
            Ok(Ok(value)) => {
                if let Some(outage) = probe
                    && self.breaker.answered(outage)
                {
                    tracing::info!(cache = %self.name, "the cache answers again");
                }
                return Ok(value);
            }
            Ok(Err(err)) => err.to_string(),
            Err(_) => format!("no answer within {:?}", Self::TIMEOUT),
        };
        if self.breaker.failed(self.now()) {
            tracing::warn!(
                cache = %self.name,
                %error,
                "the cache failed; it is skipped for {:?} at a time until it answers",
                Self::PAUSE
            );
        }
        Err(AppError::internal(format!(
            "the cache at {} failed: {error}",
            self.name
        )))
    }
}

/// Decides when commands skip a server that failed: for a pause after each
/// failure. When a pause ends, one command, the probe, tries the server,
/// and the others are skipped until it answers or the next pause ends.
/// Only a probe ends an outage, and only the outage it was let through in:
/// a command that was sent before an outage started and answers after it
/// says nothing about the server now.
///
/// Times are milliseconds from any fixed start.
#[derive(Debug)]
struct Breaker {
    /// 0 while the server answers; otherwise until when commands skip it.
    paused_until: AtomicU64,
    /// Counts the outages, so that a probe ends only its own.
    outages: AtomicU64,
    pause: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum Admission {
    /// The server answers: run the command.
    Run,
    /// A pause has ended: run the command, to find out whether the server
    /// answers again. Holds the outage it probes.
    Probe(u64),
    /// The server failed: fail the command without sending it.
    Skip,
}

impl Breaker {
    fn new(pause: Duration) -> Self {
        Self {
            paused_until: AtomicU64::new(0),
            outages: AtomicU64::new(0),
            pause: u64::try_from(pause.as_millis()).unwrap_or(u64::MAX).max(1),
        }
    }

    /// Whether a command may run at `now`.
    ///
    /// Every atomic here is alone, guarding no other memory, so `Relaxed`
    /// is enough.
    fn admit(&self, now: u64) -> Admission {
        let until = self.paused_until.load(Ordering::Relaxed);
        if until == 0 {
            return Admission::Run;
        }
        if now < until {
            return Admission::Skip;
        }
        // The first command to see that the pause has ended starts the next
        // one, so the commands after it are skipped while it finds out.
        let next = now.saturating_add(self.pause);
        match self
            .paused_until
            .compare_exchange(until, next, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => Admission::Probe(self.outages.load(Ordering::Relaxed)),
            Err(_) => Admission::Skip,
        }
    }

    /// Records that the probe of `outage` answered. True when that ends
    /// the outage; false if a later one has started since.
    fn answered(&self, outage: u64) -> bool {
        self.outages.load(Ordering::Relaxed) == outage
            && self.paused_until.swap(0, Ordering::Relaxed) != 0
    }

    /// Records that the server failed at `now`. True when that starts an
    /// outage.
    fn failed(&self, now: u64) -> bool {
        let until = now.saturating_add(self.pause);
        let started = self.paused_until.swap(until, Ordering::Relaxed) == 0;
        if started {
            self.outages.fetch_add(1, Ordering::Relaxed);
        }
        started
    }
}

/// Written by hand: the connections have nothing worth logging.
impl fmt::Debug for RedisCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RedisCache")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// A connection to the Redis at `url` (`redis://host:6379/0`, or
/// `rediss://` for TLS), made on first use and made again when lost.
pub fn redis_connection(url: &str) -> Result<ConnectionManager, RedisError> {
    let config = ConnectionManagerConfig::new()
        .set_connection_timeout(Some(RedisCache::TIMEOUT))
        .set_response_timeout(Some(RedisCache::TIMEOUT))
        // Requests do not wait for reconnections: see RedisCache::run.
        .set_number_of_retries(1);
    ConnectionManager::new_lazy_with_config(redis::Client::open(url)?, config)
}

/// A cheap round trip. `Resources::check_caches` sends it to each cache
/// server once, as `bento serve` starts. Readiness leaves caches out.
pub async fn ping_redis(connection: &ConnectionManager) -> Result<(), RedisError> {
    redis::cmd("PING")
        .query_async::<String>(&mut connection.clone())
        .await
        .map(drop)
}

#[async_trait]
impl Cache for RedisCache {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        let mut command = redis::cmd("GET");
        command.arg(key);
        self.run(&self.reader, command).await
    }

    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
        // Within u64: MAX_TTL is a year.
        let millis = u64::try_from(clamp(ttl).as_millis()).unwrap_or(u64::MAX);
        let mut command = redis::cmd("SET");
        command.arg(key).arg(value).arg("PX").arg(millis);
        self.run(&self.writer, command).await
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        let mut command = redis::cmd("DEL");
        command.arg(key);
        self.run::<()>(&self.writer, command).await
    }
}

/// Puts `<namespace>:` in front of every key, so that modules sharing a
/// cache server never read or overwrite each other's entries. `server`
/// gives each module its cache this way, in the module's name.
pub struct Namespaced {
    inner: Arc<dyn Cache>,
    prefix: String,
}

impl Namespaced {
    pub fn new(inner: Arc<dyn Cache>, namespace: &str) -> Self {
        Self {
            inner,
            prefix: format!("{namespace}:"),
        }
    }

    fn key(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }
}

#[async_trait]
impl Cache for Namespaced {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        self.inner.get(&self.key(key)).await
    }

    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
        self.inner.set(&self.key(key), value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        self.inner.delete(&self.key(key)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_full_memory_cache_drops_expired_entries_then_the_closest_to_expiring() {
        let cache = MemoryCache::with_capacity(2);
        cache
            .set("expired", b"1", Duration::from_millis(1))
            .await
            .unwrap();
        cache.set("long", b"2", 10 * MINUTE).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;

        cache.set("short", b"3", MINUTE).await.unwrap();
        assert_eq!(cache.get("long").await.unwrap(), Some(b"2".to_vec()));
        assert_eq!(cache.get("short").await.unwrap(), Some(b"3".to_vec()));

        cache.set("newest", b"4", 5 * MINUTE).await.unwrap();
        assert_eq!(cache.get("short").await.unwrap(), None);
        assert_eq!(cache.get("long").await.unwrap(), Some(b"2".to_vec()));
        assert_eq!(cache.get("newest").await.unwrap(), Some(b"4".to_vec()));
    }

    #[tokio::test]
    async fn replacing_an_entry_in_a_full_memory_cache_drops_nothing() {
        let cache = MemoryCache::with_capacity(2);
        cache.set("a", b"1", MINUTE).await.unwrap();
        cache.set("b", b"2", MINUTE).await.unwrap();

        cache.set("a", b"3", MINUTE).await.unwrap();

        assert_eq!(cache.get("a").await.unwrap(), Some(b"3".to_vec()));
        assert_eq!(cache.get("b").await.unwrap(), Some(b"2".to_vec()));
    }

    #[test]
    fn a_failure_skips_the_server_until_the_pause_ends() {
        let breaker = Breaker::new(Duration::from_secs(5));
        assert_eq!(breaker.admit(0), Admission::Run);

        assert!(breaker.failed(1_000), "the outage starts");

        assert_eq!(breaker.admit(1_001), Admission::Skip);
        assert_eq!(breaker.admit(5_999), Admission::Skip);
        assert_eq!(breaker.admit(6_000), Admission::Probe(1));
    }

    #[test]
    fn when_a_pause_ends_one_command_tries_the_server_and_the_others_are_skipped() {
        let breaker = Breaker::new(Duration::from_secs(5));
        breaker.failed(0);

        assert_eq!(breaker.admit(5_000), Admission::Probe(1));
        assert_eq!(breaker.admit(5_000), Admission::Skip);
        assert_eq!(breaker.admit(9_999), Admission::Skip);
        // The probe has not answered: another one tries a pause later.
        assert_eq!(breaker.admit(10_000), Admission::Probe(1));
    }

    #[test]
    fn an_outage_is_reported_once_when_it_starts_and_once_when_it_ends() {
        let breaker = Breaker::new(Duration::from_secs(5));
        assert!(!breaker.answered(0), "no outage to end");

        assert!(breaker.failed(0));
        assert_eq!(breaker.admit(5_000), Admission::Probe(1));
        assert!(!breaker.failed(5_100), "the same outage");
        assert_eq!(breaker.admit(10_100), Admission::Probe(1));
        assert!(breaker.answered(1), "the outage ends");

        assert_eq!(breaker.admit(10_200), Admission::Run);
        assert!(!breaker.answered(1));
    }

    #[test]
    fn only_the_probe_of_an_outage_ends_it() {
        let breaker = Breaker::new(Duration::from_secs(5));
        // Sent before the outage; its answer ends nothing, since run() asks
        // the breaker only about probes.
        assert_eq!(breaker.admit(0), Admission::Run);
        assert!(breaker.failed(100), "another command fails");
        assert_eq!(breaker.admit(200), Admission::Skip);

        let Admission::Probe(first) = breaker.admit(5_100) else {
            panic!("the pause has ended");
        };
        assert!(breaker.answered(first));
        assert!(breaker.failed(5_200), "a second outage");
        assert!(
            !breaker.answered(first),
            "a late answer to the first probe does not end the second outage"
        );
        assert_eq!(breaker.admit(5_300), Admission::Skip);
    }

    #[tokio::test]
    async fn a_redis_that_is_down_costs_one_timeout_then_nothing_for_a_while() {
        // Nothing listens on port 1.
        let connection = redis_connection("redis://127.0.0.1:1").unwrap();
        let cache = RedisCache::new("TEST_CACHE_URL", connection.clone(), connection);

        let started = Instant::now();
        let first = cache.get("key").await;
        let failed_in = started.elapsed();
        let paused = Instant::now();
        let second = cache.set("key", b"value", MINUTE).await;

        assert!(first.is_err() && second.is_err());
        assert!(
            failed_in <= RedisCache::TIMEOUT + Duration::from_millis(250),
            "{failed_in:?}"
        );
        assert!(
            paused.elapsed() < Duration::from_millis(10),
            "{:?}",
            paused.elapsed()
        );
        let message = format!("{:?}", second.unwrap_err());
        assert!(message.contains("TEST_CACHE_URL is paused"), "{message}");
    }

    #[tokio::test]
    async fn namespaces_keep_modules_apart_in_one_cache() {
        let shared: Arc<dyn Cache> = Arc::new(MemoryCache::default());
        let orders = Namespaced::new(shared.clone(), "orders");
        let files = Namespaced::new(shared.clone(), "files");

        orders.set("key", b"orders", MINUTE).await.unwrap();
        files.set("key", b"files", MINUTE).await.unwrap();
        files.delete("key").await.unwrap();

        assert_eq!(orders.get("key").await.unwrap(), Some(b"orders".to_vec()));
        assert_eq!(files.get("key").await.unwrap(), None);
        assert_eq!(
            shared.get("orders:key").await.unwrap(),
            Some(b"orders".to_vec())
        );
    }
}
