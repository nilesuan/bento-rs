//! Caches: the [`Cache`] port, kept in this process's memory
//! ([`MemoryCache`]) or in Redis and the services that speak its protocol
//! ([`RedisCache`]).

use std::{
    collections::HashMap,
    fmt, io,
    sync::{
        Arc, LazyLock, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use kernel::{AppError, TenantId};
use redis::{
    Cmd, ErrorKind, FromRedisValue, IntoConnectionInfo as _, Pipeline, RedisError, ServerErrorKind,
    Value,
    aio::{ConnectionManager, ConnectionManagerConfig},
    io::tcp::{TcpSettings, socket2::TcpKeepalive},
};
use tokio::{
    runtime::Runtime,
    sync::{OwnedSemaphorePermit, Semaphore, oneshot},
};
use tracing::{Instrument as _, instrument::WithSubscriber as _};
use uuid::Uuid;

use crate::{telemetry, tenants::works_for};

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

/// A [`Cache`] in Redis, or in a server that speaks its protocol and runs
/// without cluster mode: Valkey, or an ElastiCache node-based cluster with
/// cluster mode disabled. Every instance of the server shares it.
///
/// The client does not speak the Cluster protocol: in a cluster of several
/// shards, a key whose hash slot another shard holds is refused, with
/// `MOVED`, and never cached, and a replica in cluster mode refuses every
/// key. So MemoryDB, ElastiCache Serverless and such a cluster are not
/// supported (ADR 0104). A cluster of one shard works through its primary
/// alone, and not for the identity module.
///
/// The identity module's cache server, `IDENTITY_CACHE_URL`'s or else
/// `CACHE_URL`'s, must run without cluster mode. Through
/// [`command`](Self::command), the identity module checks its list of
/// revoked tokens with one `MGET` of three or four keys, and counts an
/// attempt with one `EVAL` of a key per limit, two for signing in by
/// default: in cluster mode, a server refuses a command whose keys are in
/// more than one hash slot, with `CROSSSLOT`. So Redis or Valkey, with or
/// without replicas, or an ElastiCache node-based cluster with cluster mode
/// disabled, can keep them, set to `noeviction`; MemoryDB, ElastiCache
/// Serverless and ElastiCache with cluster mode enabled run in cluster
/// mode, and are not supported for it (ADR 0038, KI-30).
///
/// Reads go to the reader, writes to the writer; they are the same
/// connection unless a replica is configured (`CACHE_READ_URL`). A read
/// from a replica can miss a value set a moment before, which a cache
/// treats as any other miss, or return the value that a `set` or `delete`
/// has just replaced: see [`Cache`] for what may be cached.
///
/// A cache must never be what makes a request slow. A command fails after
/// [`RedisCache::TIMEOUT`]. One whose connection was lost, as when the
/// server restarted, is sent again, once, on a new one, within that time:
/// so it runs twice when only its answer was lost, and what is sent here
/// must do no harm twice. After a command that gets no answer, every
/// command fails at once for [`RedisCache::PAUSE`], so that requests do not
/// wait on a server that is down; then one command tries the server, and
/// the others keep failing at once until it answers. An outage is logged
/// when it starts and when it ends. A command that the server refuses,
/// such as one that an ACL does not allow, fails alone: the server
/// answered, so it starts no pause, and, when it is the command that tries
/// the server, it ends the outage, as a value does. It is logged at WARN,
/// naming the variable and what the server answered, once a
/// [`PAUSE`](RedisCache::PAUSE) at most, since the adapters that cache
/// treat it as a miss and log it only at DEBUG.
///
/// What is sent runs to its end, even when whoever asked for it no longer
/// waits: what the server does with it counts for every command after it.
/// What is to follow from its answer can do the same
/// ([`RedisCache::command_then`]).
///
/// When another server takes over, the one that a command goes to may live
/// on as a replica, with its clients still connected. The command that
/// finds that out is sent again, on a new connection
/// ([`RedisConnection`]), so nothing pauses once the URL names the new
/// primary.
#[derive(Clone)]
pub struct RedisCache {
    /// Names the server in logs: the variable that set its URL.
    name: Arc<str>,
    writer: RedisConnection,
    reader: RedisConnection,
    breaker: Arc<Breaker>,
    /// Where the breaker's time starts.
    started: Instant,
}

impl RedisCache {
    /// The longest a command may take from when it is sent, reconnecting
    /// included.
    pub const TIMEOUT: Duration = Duration::from_millis(500);

    /// How long the cache is skipped after a command gets no answer, and
    /// how long after a refused command that was logged the others are not.
    pub const PAUSE: Duration = Duration::from_secs(5);

    /// The most commands under way at once on one connection. The others
    /// wait for a place, first come, first served, and their
    /// [`TIMEOUT`](Self::TIMEOUT) starts once they have it, so that it
    /// measures the server, and not the line in front of it. This many at
    /// once, to a server a millisecond away, can still be 256,000 a second.
    ///
    /// A [`command`](Self::command) waits there for a
    /// [`PATIENCE`](Self::PATIENCE) at most, and what the [`Cache`] port
    /// sends for a [`CACHED_PATIENCE`](Self::CACHED_PATIENCE). One that gets
    /// no place is not sent, and fails alone.
    const MOST_AT_ONCE: usize = 256;

    /// How long a [`command`](Self::command) waits for its place: to its
    /// adapter, giving up is an error, which may fail a request. As long as
    /// one from each of 1,024 connections, `APP_MAX_CONNECTIONS`'s default,
    /// would take a server that answers each just in time. Not longer: a
    /// request may send a few of them, one after the other.
    const PATIENCE: Duration = Duration::from_secs(2);

    /// How long what the [`Cache`] port sends waits for its place. Long
    /// enough for a thousand at once to have theirs, on a server a few
    /// milliseconds away; short enough that one which cannot keep up costs a
    /// request little, since its adapters take giving up for a miss, and
    /// find the value where it comes from.
    const CACHED_PATIENCE: Duration = Duration::from_millis(50);

    /// `name` says which server it is in logs, such as `CACHE_URL`.
    pub fn new(name: &str, writer: RedisConnection, reader: RedisConnection) -> Self {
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
    /// within [`TIMEOUT`](Self::TIMEOUT), again on a new connection when its
    /// own was lost, and failing at once during a [`PAUSE`](Self::PAUSE). So
    /// `command` must do no harm when it runs twice. Behind other commands,
    /// it waits for its turn for 2 seconds at most, where those wait for
    /// 50 ms.
    ///
    /// For what an adapter keeps in the cache server that is not a cache,
    /// such as the identity module's revoked tokens: such an adapter treats
    /// an error as an error, never as a miss, and builds this cache on the
    /// writer alone, so that it never reads a replica that has not caught
    /// up.
    pub async fn command<T>(&self, command: Cmd) -> Result<T, AppError>
    where
        T: FromRedisValue + Send + 'static,
    {
        self.run(&self.writer, command, Self::PATIENCE).await
    }

    /// Runs `command` as [`command`](Self::command) does, then `then` on the
    /// server's answer, its value or the error of its refusal, and returns
    /// what `then` does. A refusal is logged as it is for any command.
    ///
    /// Once the command is sent, both run to their end, even when whoever
    /// asked for it no longer waits: for what has to follow from an answer,
    /// such as what an adapter remembers of it, or says in the log. It is
    /// also for an adapter that has an answer of its own for a refusal, such
    /// as one that has read the server and cannot write to it.
    pub async fn command_then<T, U>(
        &self,
        command: Cmd,
        then: impl FnOnce(Result<T, AppError>) -> U + Send + 'static,
    ) -> Result<U, AppError>
    where
        T: FromRedisValue + Send + 'static,
        U: Send + 'static,
    {
        self.answer(&self.writer, command, Self::PATIENCE, then)
            .await
    }

    /// Runs `command` as [`command`](Self::command) does, and says which run
    /// of the server answered it: its `run_id`, which Redis and Valkey draw
    /// at random as their process starts, and keep until it ends. For an
    /// adapter that must know that the server still has all that it was
    /// sent: a server that restarted may have loaded an older snapshot of
    /// its data, and a replica that took over may have missed the last
    /// writes, but each answers with a `run_id` of its own.
    ///
    /// `INFO replication` goes before the command and `INFO server` after
    /// it, in one round trip on one connection, which cannot outlive the
    /// server's process, so one run answers them all. Behind a proxy that
    /// moves to the server that took over between them, the one before it
    /// has said whether it is a replica, and the run named is the last one:
    /// never one from before the run that answered the command. A replica's
    /// answer is not returned, since what it holds is another server's, and
    /// may be older: it counts as no answer, as its refusal of a write does.
    /// A server that names no run is an error.
    pub async fn command_with_run_id<T>(&self, command: Cmd) -> Result<(T, String), AppError>
    where
        T: FromRedisValue + Send + 'static,
    {
        let (_, value, server): (Value, T, String) = self
            .run(&self.writer, Request::on_run(command), Self::PATIENCE)
            .await?;
        match run_id(&server) {
            Some(run_id) => Ok((value, run_id)),
            None => Err(AppError::internal(format!(
                "the cache at {} did not say which run of it answers: {NO_RUN_ID}",
                self.name
            ))),
        }
    }

    /// The server's `maxmemory-policy`, such as `noeviction` or
    /// `allkeys-lru`, if it says. Managed services may refuse `CONFIG`,
    /// so this is asked outside the pause after failures: a refusal is no
    /// outage. `None` when the server does not say.
    pub async fn eviction_policy(&self) -> Option<String> {
        let mut command = redis::cmd("CONFIG");
        command.arg("GET").arg("maxmemory-policy");
        let reply = self.ask::<Vec<String>>(command).await.ok()?;
        reply.into_iter().nth(1)
    }

    /// Runs `command` on the writer within [`TIMEOUT`](Self::TIMEOUT), and
    /// outside the pause after failures, as
    /// [`eviction_policy`](Self::eviction_policy) asks: for a check made as
    /// a command starts, such as whether the server runs a module's script,
    /// which tells a server that refuses the command from one that does not
    /// answer, and pauses nothing.
    pub async fn check<T>(&self, command: Cmd) -> Result<T, Unchecked>
    where
        T: FromRedisValue + Send + 'static,
    {
        self.ask(command).await
    }

    /// The same for a command that runs through
    /// [`command_with_run_id`](Self::command_with_run_id). A server that
    /// does not let its user run `INFO`, or whose `INFO` names no run,
    /// refuses it.
    pub async fn check_with_run_id<T>(&self, command: Cmd) -> Result<(T, String), Unchecked>
    where
        T: FromRedisValue + Send + 'static,
    {
        let (_, value, server): (Value, T, String) = self.ask(Request::on_run(command)).await?;
        match run_id(&server) {
            Some(run_id) => Ok((value, run_id)),
            None => Err(Unchecked::Refused {
                cache: self.name.clone(),
                error: NO_RUN_ID.to_owned(),
            }),
        }
    }

    /// Sends `request` to the writer, for a check.
    async fn ask<T>(&self, request: impl Into<Request>) -> Result<T, Unchecked>
    where
        T: FromRedisValue + Send + 'static,
    {
        let (request, writer) = (request.into(), self.writer.clone());
        let asked = async move { Reply::to(writer.send(&request), writer.0.timeout).await };
        let reply = self.writer.reply(asked).await;
        let cache = self.name.clone();
        match reply {
            Reply::Value(value) => Ok(value),
            Reply::Refused(error) => Err(Unchecked::Refused { cache, error }),
            Reply::NoAnswer(error) => Err(Unchecked::NoAnswer { cache, error }),
        }
    }

    /// What the server returns for `request`: an error if it refuses it, or
    /// does not answer, or if it gets no place within `patience`.
    async fn run<T>(
        &self,
        connection: &RedisConnection,
        request: impl Into<Request>,
        patience: Duration,
    ) -> Result<T, AppError>
    where
        T: FromRedisValue + Send + 'static,
    {
        self.answer(connection, request, patience, |answer| answer)
            .await?
    }

    /// Runs `request` on `connection`, unless the cache is paused, then
    /// `then` on what the server answers: a value, or the error of its
    /// refusal. One that gets no answer is an error, and starts a pause; one
    /// that the server refuses fails alone, and ends the outage when it is
    /// the probe, as a value does. One that gets no place within `patience`
    /// is an error too, and says nothing about the server.
    ///
    /// While it waits for its place, it goes with whoever asked for it, and
    /// is not sent once they have left. Then it runs to its end, and so does
    /// `then`. It waits where the connection lives, too: a runtime that a
    /// flood keeps busy would leave a free place empty until it came to the
    /// next in line, and the line behind it would wait for too long.
    async fn answer<T, U>(
        &self,
        connection: &RedisConnection,
        request: impl Into<Request>,
        patience: Duration,
        then: impl FnOnce(Result<T, AppError>) -> U + Send + 'static,
    ) -> Result<U, AppError>
    where
        T: FromRedisValue + Send + 'static,
        U: Send + 'static,
    {
        let request = request.into();
        // Before it waits behind others, and again after: an outage may have
        // started since.
        if self.breaker.is_paused(self.now()) {
            return Err(self.paused());
        }
        let (cache, on) = (self.clone(), connection.clone());
        // Dropped as soon as whoever asked for it no longer waits.
        let (_waits, left) = oneshot::channel::<()>();
        let exchange = async move {
            let place = tokio::select! {
                // In this order: once nobody waits for the answer, a free
                // place is for the next in line.
                biased;
                _ = left => return Err(cache.error("is not asked: nobody waits for it")),
                place = on.place(patience) => place,
            };
            let place = place.ok_or_else(|| cache.no_place(patience))?;
            let probe = match cache.breaker.admit(cache.now()) {
                Admission::Run => None,
                Admission::Probe(outage) => Some(outage),
                Admission::Skip => return Err(cache.paused()),
            };
            let reply = cache.exchange(&on, &request, probe).await;
            // Not before: whoever gets it must find the pause that this
            // may have started.
            drop(place);
            match reply {
                Reply::Value(value) => Ok(then(Ok(value))),
                Reply::Refused(error) => {
                    let refusal = cache.error(&format!("refused the command: {error}"));
                    Ok(then(Err(refusal)))
                }
                Reply::NoAnswer(error) => Err(cache.error(&format!("failed: {error}"))),
            }
        };
        let ended = connection.run(exchange).await;
        ended.unwrap_or_else(|err| Err(self.error(&format!("failed: {err}"))))
    }

    /// The error that the cache, which is named by its variable, `did`.
    fn error(&self, did: &str) -> AppError {
        AppError::internal(format!("the cache at {} {did}", self.name))
    }

    /// The error of a command that is not sent, since an outage is not over.
    fn paused(&self) -> AppError {
        self.error("is paused after a failure")
    }

    /// Sends `request` on `connection`, as the probe of an outage when it
    /// holds one, and records what became of it, and logs that where it
    /// changes something. A refusal is logged once a [`PAUSE`](Self::PAUSE)
    /// at most. Only in what [`RedisConnection::run`] runs, to its end: what
    /// the server did would otherwise be lost with whoever asked.
    async fn exchange<T: FromRedisValue>(
        &self,
        connection: &RedisConnection,
        request: &Request,
        probe: Option<u64>,
    ) -> Reply<T> {
        let answer = async {
            match connection.send(request).await {
                // The client finds that its connection was lost, as when the
                // server restarted or closed one that nothing used, only when
                // a command fails on it, and then connects again. That says
                // nothing about the server now, so the command is sent again,
                // on the new connection.
                Err(err) if err.is_connection_dropped() => connection.send(request).await,
                // It also reports a reconnection that failed while the server
                // was down to the next command. So a probe gets a second try,
                // unless the server refused it: that is an answer, and a
                // script that failed part way would run its first part again.
                Err(err) if probe.is_some() && !refused(&err) => connection.send(request).await,
                result => result,
            }
        };
        let reply = Reply::to(answer, connection.0.timeout).await;
        let turn = self.breaker.record(probe, reply.answered(), self.now());
        if turn == Some(Turn::Ended) {
            tracing::info!(cache = %self.name, "the cache answers again");
        }
        match &reply {
            Reply::Refused(error) if self.breaker.refusal(self.now()) => tracing::warn!(
                cache = %self.name,
                %error,
                "the cache refused a command; it is not skipped, and refusals in the next {:?} are not logged",
                Self::PAUSE
            ),
            Reply::NoAnswer(error) if turn == Some(Turn::Started) => tracing::warn!(
                cache = %self.name,
                %error,
                "the cache failed; it is skipped for {:?} at a time until it answers",
                Self::PAUSE
            ),
            _ => {}
        }
        reply
    }

    /// The error of a command that got no place within `patience`, which is
    /// logged once a [`PAUSE`](Self::PAUSE) at most: the server is slow, or
    /// is asked for more than it keeps up with.
    fn no_place(&self, patience: Duration) -> AppError {
        if self.breaker.crowded(self.now()) {
            tracing::warn!(
                cache = %self.name,
                "a command waited {patience:?} behind others for the cache, and was not sent; it is not skipped, and others that do in the next {:?} are not logged",
                Self::PAUSE
            );
        }
        self.error(&format!(
            "had {} commands under way for {patience:?}, and no place for another",
            Self::MOST_AT_ONCE
        ))
    }
}

/// What the server is sent in one round trip, on one connection.
enum Request {
    Command(Cmd),
    /// A command between two questions about the server itself: three
    /// answers, or an error when one of them is one.
    OnRun(Pipeline),
}

impl From<Cmd> for Request {
    fn from(command: Cmd) -> Self {
        Self::Command(command)
    }
}

impl Request {
    /// The question that [`says_replica`] reads the answer to, `command`,
    /// then [`run_id`]'s: in that order, so that a server that takes over
    /// between them vouches for nothing that the one before it answered
    /// ([`RedisCache::command_with_run_id`]).
    fn on_run(command: Cmd) -> Self {
        let mut commands = redis::pipe();
        commands
            .cmd("INFO")
            .arg("replication")
            .add_command(command)
            .cmd("INFO")
            .arg("server");
        Self::OnRun(commands)
    }

    /// Sends it on `connection`. What a replica says of itself fails it as
    /// its refusal of a write does.
    async fn send(&self, mut connection: ConnectionManager) -> Result<Value, RedisError> {
        match self {
            Self::Command(command) => command.query_async(&mut connection).await,
            Self::OnRun(commands) => {
                let answers: Vec<Value> = commands.query_async(&mut connection).await?;
                if answers.first().is_some_and(says_replica) {
                    return Err(RedisError::from((
                        ErrorKind::Server(ServerErrorKind::ReadOnly),
                        "its INFO says that it is a replica",
                    )));
                }
                Ok(Value::Array(answers))
            }
        }
    }
}

/// Whether what `INFO replication` answered is a replica's. A server that
/// does not say is taken for a primary.
fn says_replica(info: &Value) -> bool {
    String::from_redis_value_ref(info)
        .is_ok_and(|info| info.lines().any(|line| line.trim_end() == "role:slave"))
}

/// The `run_id` in what `INFO server` answered, a line for each field, if
/// it can have been drawn at random: Redis and Valkey draw 40 hexadecimal
/// digits. A service that puts the same text there whichever run answers,
/// such as a zero, does not say which one does.
fn run_id(info: &str) -> Option<String> {
    let run_id = info
        .lines()
        .find_map(|line| line.strip_prefix("run_id:"))?
        .trim();
    let mut pairs = run_id.bytes().zip(run_id.bytes().skip(1));
    let drawn = run_id.len() == 40
        && run_id.bytes().all(|digit| digit.is_ascii_hexdigit())
        && pairs.any(|(digit, next)| digit != next);
    drawn.then(|| run_id.to_owned())
}

/// Why a server whose `INFO` names no run is not used.
const NO_RUN_ID: &str = "its INFO has no run_id of 40 random hexadecimal digits";

/// What became of a command: the server answered it, with a value or with
/// a refusal, or it did not. [`RedisCache::answer`] pauses the cache only for
/// the last, and [`RedisCache::check`] tells the last two apart.
#[derive(Debug)]
enum Reply<T> {
    /// The server answered with a value.
    Value(T),
    /// The server answered with an error that [`refused`] counts as a
    /// refusal of the command.
    Refused(String),
    /// The server did not answer within [`RedisCache::TIMEOUT`], could not
    /// be reached or signed in to, dropped the connection, or answered that
    /// it cannot yet, as while it loads its data or fails over.
    NoAnswer(String),
}

impl<T> Reply<T> {
    /// What the client returned for the command, or the time that it had,
    /// when it did not return within that.
    fn of(outcome: Result<Result<T, RedisError>, Duration>) -> Self {
        match outcome {
            Ok(Ok(value)) => Self::Value(value),
            Ok(Err(err)) if refused(&err) => Self::Refused(err.to_string()),
            Ok(Err(err)) => Self::NoAnswer(err.to_string()),
            Err(timeout) => Self::NoAnswer(format!("no answer within {timeout:?}")),
        }
    }

    /// Whether the server answered: with a value, or with a refusal.
    fn answered(&self) -> bool {
        !matches!(self, Self::NoAnswer(_))
    }
}

impl<T: FromRedisValue> Reply<T> {
    /// What becomes of the command that `exchange` sends, which has `timeout`
    /// from now.
    async fn to(
        exchange: impl Future<Output = Result<Value, RedisError>>,
        timeout: Duration,
    ) -> Self {
        let outcome = tokio::time::timeout(timeout, exchange).await;
        let outcome = outcome.map(|answer| Ok(T::from_redis_value(answer?)?));
        Self::of(outcome.map_err(|_| timeout))
    }
}

/// Why [`RedisCache::check`] got no value. Each names the server by the
/// variable that set its URL, never by the URL, which may hold a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unchecked {
    /// The server answered the command with an error, such as an ACL's
    /// `NOPERM`, `ERR unknown command`, or a script's error, or without the
    /// `run_id` that [`RedisCache::check_with_run_id`] asks for: it refuses
    /// the command, and will refuse it again until it is configured
    /// otherwise.
    Refused { cache: Arc<str>, error: String },
    /// The server did not answer within [`RedisCache::TIMEOUT`], could not
    /// be reached or signed in to, or answered that it cannot yet, as while
    /// it loads its data or fails over: it may run the command once it
    /// answers.
    NoAnswer { cache: Arc<str>, error: String },
}

impl fmt::Display for Unchecked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { cache, error } => {
                write!(f, "the cache at {cache} refused the command: {error}")
            }
            Self::NoAnswer { cache, error } => {
                write!(f, "the cache at {cache} did not answer: {error}")
            }
        }
    }
}

impl std::error::Error for Unchecked {}

/// Whether `err` is the server's refusal of a command, which it will
/// repeat while it stays as it is, rather than no answer: an error that
/// the server sent back, such as an ACL's `NOPERM`, `ERR unknown command`,
/// `NOSCRIPT`, a script's error, or `OOM` for a write while it is out of
/// memory, but not one that says to try again, as while it loads its data,
/// runs a script past its time limit (`BUSY`) or fails over, nor a
/// replica's. Any other error, such as a connection that fails or a reply
/// that the client cannot read, is no answer too. The one place that
/// decides what [`RedisCache::check`] calls a refusal, and what pauses the
/// cache: a refusal pauses nothing ([`Reply`]).
fn refused(err: &RedisError) -> bool {
    match err.kind() {
        _ if may_be_from_a_replica(err) => false,
        // The redis crate knows no kind for `BUSY`, the answer to every
        // other command while a script runs past its time limit. Its
        // `code()` is `None` for a pipeline: each command has its own.
        ErrorKind::Extension => !err
            .clone()
            .into_server_errors()
            .is_some_and(|errors| errors.iter().any(|(_, error)| error.code() == "BUSY")),
        ErrorKind::Server(kind) => !matches!(
            kind,
            ServerErrorKind::TryAgain | ServerErrorKind::ClusterDown
        ),
        _ => false,
    }
}

/// Whether `err` is what a server answers that may have become a replica:
/// `READONLY` to a write; `MASTERDOWN` to any command while it has lost its
/// primary and serves no old data; or `LOADING` to any while it loads its
/// data, as one that must copy its new primary's whole does, and one that
/// has just started. In each case it ran nothing, so the request can be sent
/// again. Redis before 7.0 answers a script that writes with an error of the
/// script's own, `ERR`, that has the `READONLY` in its text.
fn may_be_from_a_replica(err: &RedisError) -> bool {
    matches!(
        err.kind(),
        ErrorKind::Server(
            ServerErrorKind::ReadOnly | ServerErrorKind::MasterDown | ServerErrorKind::BusyLoading
        )
    ) || err
        .detail()
        .is_some_and(|detail| detail.contains("-READONLY "))
}

/// Decides when commands skip a server that failed: for a pause after each
/// command that got no answer. When a pause ends, one command, the probe,
/// tries the server, and the others are skipped until it answers, with a
/// value or a refusal, or the next pause ends. Only a probe ends an outage,
/// and only the outage it was let through in: a command that was sent
/// before an outage started and answers after it says nothing about the
/// server now.
///
/// It also decides which of the commands that fail alone are logged: one
/// that was refused ([`refusal`](Self::refusal)) and one that got no place
/// ([`crowded`](Self::crowded)) a pause at most, which changes nothing else.
///
/// Times are milliseconds from any fixed start.
#[derive(Debug)]
struct Breaker {
    /// 0 while the server answers; otherwise until when commands skip it.
    paused_until: AtomicU64,
    /// Counts the outages, so that a probe ends only its own.
    outages: AtomicU64,
    /// Until when a refused command is not logged: a pause after the last
    /// one that was; 0 before any was.
    refusals_quiet_until: AtomicU64,
    /// The same for a command that got no place.
    crowds_quiet_until: AtomicU64,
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

/// What a command changed in the [`Breaker`], to log.
#[derive(Debug, PartialEq, Eq)]
enum Turn {
    /// An outage started: commands skip the server for a pause.
    Started,
    /// The probe of the outage under way got an answer: the outage ended.
    Ended,
}

impl Breaker {
    fn new(pause: Duration) -> Self {
        Self {
            paused_until: AtomicU64::new(0),
            outages: AtomicU64::new(0),
            refusals_quiet_until: AtomicU64::new(0),
            crowds_quiet_until: AtomicU64::new(0),
            pause: u64::try_from(pause.as_millis()).unwrap_or(u64::MAX).max(1),
        }
    }

    /// Whether commands skip the server at `now`, whatever they are.
    ///
    /// Every atomic here is alone, guarding no other memory, so `Relaxed`
    /// is enough.
    fn is_paused(&self, now: u64) -> bool {
        now < self.paused_until.load(Ordering::Relaxed)
    }

    /// Whether a command may run at `now`.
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

    /// Records that a command got no answer at `now`. True when that starts
    /// an outage.
    fn failed(&self, now: u64) -> bool {
        let until = now.saturating_add(self.pause);
        let started = self.paused_until.swap(until, Ordering::Relaxed) == 0;
        if started {
            self.outages.fetch_add(1, Ordering::Relaxed);
        }
        started
    }

    /// Records what became of a command at `now`: whether the server
    /// answered it, and the outage it probed, if [`admit`](Self::admit) let
    /// it through as a probe. An answer ends that outage, and changes
    /// nothing else; no answer starts an outage, or another pause in the
    /// one under way. Returns what changed.
    fn record(&self, probe: Option<u64>, answered: bool, now: u64) -> Option<Turn> {
        if answered {
            probe
                .filter(|outage| self.answered(*outage))
                .map(|_| Turn::Ended)
        } else {
            self.failed(now).then_some(Turn::Started)
        }
    }

    /// Records that the server refused a command at `now`. True when that
    /// is to be logged: the first refusal, then the first that comes a pause
    /// or more after the last one logged, so that a server that refuses
    /// every command is logged once a pause, not at each. Of the commands
    /// refused at once, one is logged. It changes nothing else: what a
    /// refusal does to a pause, [`record`](Self::record) decides.
    fn refusal(&self, now: u64) -> bool {
        self.first_in_a_pause(&self.refusals_quiet_until, now)
    }

    /// The same for a command that got no place at `now`.
    fn crowded(&self, now: u64) -> bool {
        self.first_in_a_pause(&self.crowds_quiet_until, now)
    }

    /// Whether `now` is a pause or more after the last time that this was
    /// true for `quiet_until`, which it moves on when it is.
    fn first_in_a_pause(&self, quiet_until: &AtomicU64, now: u64) -> bool {
        let until = quiet_until.load(Ordering::Relaxed);
        let next = now.saturating_add(self.pause);
        now >= until
            && quiet_until
                .compare_exchange(until, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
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

/// The thread that the connections apart live on
/// ([`redis_connection_apart`]): they are made, written to and read there,
/// and what is asked over them is timed there.
static APART: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("caches-apart")
        .enable_all()
        .build()
        .expect("the process can start one more thread")
});

/// A connection to a Redis, which its clones share: made on first use, and
/// made again when it is lost, or when what answers on it is, or may be, a
/// replica. A server that was the primary may live on as a replica of the
/// one that took over, without closing its clients' connections. It refuses
/// every write, and what it holds may be older than the new primary's; a new
/// connection goes to the server that the URL names by now. While it loads
/// the new primary's data, it answers `LOADING` to everything else, as a
/// server that has just started does too: that one is asked twice, in vain.
#[derive(Clone)]
pub struct RedisConnection(Arc<Shared>);

struct Shared {
    client: redis::Client,
    current: Mutex<Current>,
    /// Whether it lives on [`APART`].
    apart: bool,
    /// How long what is sent on it has: [`RedisCache::TIMEOUT`], or longer
    /// in a test.
    timeout: Duration,
    /// The free ones of its [`RedisCache::MOST_AT_ONCE`] places.
    places: Arc<Semaphore>,
}

/// The connection in use.
#[derive(Clone)]
struct Current {
    manager: ConnectionManager,
    /// How many were made before it, so that of the requests that a replica
    /// answers at once on one connection, only the first replaces it.
    number: u64,
}

impl RedisConnection {
    fn open(client: redis::Client, apart: bool, timeout: Duration) -> Result<Self, RedisError> {
        // The client starts a task here already. A connection made again is
        // made in what `run` runs, so where this one lives.
        let _on_the_thread = apart.then(|| APART.enter());
        let current = Mutex::new(Current {
            manager: Self::connect(&client, timeout)?,
            number: 0,
        });
        Ok(Self(Arc::new(Shared {
            client,
            current,
            apart,
            timeout,
            places: Arc::new(Semaphore::new(RedisCache::MOST_AT_ONCE)),
        })))
    }

    fn connect(client: &redis::Client, timeout: Duration) -> Result<ConnectionManager, RedisError> {
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(timeout))
            .set_response_timeout(Some(timeout))
            // Requests do not wait for reconnections: see RedisCache::answer.
            .set_number_of_retries(1);
        ConnectionManager::new_lazy_with_config(client.clone(), config)
    }

    /// A panic while the lock was held cannot leave the connection half
    /// replaced, so a poisoned lock is still safe to use.
    fn lock(&self) -> MutexGuard<'_, Current> {
        self.0
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// A connection made after the one numbered `number`: the one in use, or
    /// a new one, which then is, if none was made since.
    fn newer_than(&self, number: u64) -> Result<Current, RedisError> {
        let mut current = self.lock();
        if current.number == number {
            *current = Current {
                manager: Self::connect(&self.0.client, self.0.timeout)?,
                number: number + 1,
            };
        }
        Ok(current.clone())
    }

    /// Waits for one of the connection's places, which is free again once
    /// what this returns is dropped: `None` when none was within `patience`.
    /// Only in what [`run`](Self::run) runs.
    async fn place(&self, patience: Duration) -> Option<OwnedSemaphorePermit> {
        let place = Arc::clone(&self.0.places).acquire_owned();
        let place = tokio::time::timeout(patience, place).await.ok()?;
        Some(place.expect("nothing closes it"))
    }

    /// What becomes of the command that `exchange` sends on this connection,
    /// where [`run`](Self::run) runs it.
    async fn reply<T: Send + 'static>(
        &self,
        exchange: impl Future<Output = Reply<T>> + Send + 'static,
    ) -> Reply<T> {
        let reply = self.run(exchange).await;
        reply.unwrap_or_else(|err| Reply::NoAnswer(err.to_string()))
    }

    /// Runs `exchange`, which sends on this connection, where the connection
    /// lives, since the client makes it where a command is first sent: on
    /// [`APART`], or on the runtime that this runs on. It runs to its end,
    /// even when whoever waits for it leaves. What it logs goes where their
    /// own does, their error reports included. An error only when it panics,
    /// which the panic hook reports.
    async fn run<T: Send + 'static>(
        &self,
        exchange: impl Future<Output = T> + Send + 'static,
    ) -> Result<T, RedisError> {
        let exchange = telemetry::in_current_reports(exchange)
            .in_current_span()
            .with_current_subscriber();
        let under_way = if self.0.apart {
            APART.spawn(exchange)
        } else {
            tokio::spawn(exchange)
        };
        under_way.await.map_err(|err| io::Error::other(err).into())
    }

    /// Sends `request`, and, if the answer is, or may be, a replica's, sends
    /// it once more, on a new connection. What was answered so ran no write,
    /// so nothing is done twice. Only in what [`run`](Self::run) runs.
    async fn send(&self, request: &Request) -> Result<Value, RedisError> {
        let current = self.lock().clone();
        match request.send(current.manager).await {
            Err(err) if may_be_from_a_replica(&err) => {
                let newer = self.newer_than(current.number)?;
                request.send(newer.manager).await
            }
            answer => answer,
        }
    }
}

/// How long nothing passes on a connection before the kernel asks the
/// server whether it is still there, and how often it asks: in less time
/// than a NAT or a firewall takes to forget a connection that nobody uses,
/// 4 minutes for some.
const KEEPALIVE_AFTER: Duration = Duration::from_secs(60);
const KEEPALIVE_EVERY: Duration = Duration::from_secs(10);

/// A connection to the Redis at `url` (`redis://host:6379/0`, or
/// `rediss://` for TLS).
///
/// One may be lost without a word, as when the server's machine is gone, or
/// something in between forgot the connection: what is sent on it is never
/// answered, nor refused. The kernel would try for some 15 minutes before
/// it gave up, and every command would fail until then. So it gives up on
/// one that is not used after about a minute (`SO_KEEPALIVE`), and, on
/// Linux, on one that is used after a [`RedisCache::PAUSE`]
/// (`TCP_USER_TIMEOUT`): the next command then finds a new one.
pub fn redis_connection(url: &str) -> Result<RedisConnection, RedisError> {
    RedisConnection::open(client(url)?, false, RedisCache::TIMEOUT)
}

/// The same, on a thread that serves no requests, for what a request fails
/// without, such as whether its token is revoked, or how many its caller has
/// made: a flood keeps the runtime that serves requests busy, and so would
/// make every such answer late. Going there and back takes each command some
/// 0.1 to 0.4 ms (ADR 0084, ADR 0132).
pub fn redis_connection_apart(url: &str) -> Result<RedisConnection, RedisError> {
    RedisConnection::open(client(url)?, true, RedisCache::TIMEOUT)
}

/// How long a command has on a [`patient_redis_connection`].
#[cfg(any(test, feature = "testing"))]
const PATIENT: Duration = Duration::from_secs(10);

/// The same as [`redis_connection`], but with 10 seconds for each command,
/// for a test of what follows from a server's answers. A machine that runs
/// tests may hold each of them up for longer than the half second that a
/// command has, and such a test would fail with nothing wrong in the code.
/// A test of that half second uses the others.
#[cfg(any(test, feature = "testing"))]
pub fn patient_redis_connection(url: &str) -> Result<RedisConnection, RedisError> {
    RedisConnection::open(client(url)?, false, PATIENT)
}

fn client(url: &str) -> Result<redis::Client, RedisError> {
    let tcp = TcpSettings::default().set_keepalive(
        TcpKeepalive::new()
            .with_time(KEEPALIVE_AFTER)
            .with_interval(KEEPALIVE_EVERY),
    );
    #[cfg(target_os = "linux")]
    let tcp = tcp.set_user_timeout(RedisCache::PAUSE);
    let server = url.into_connection_info()?.set_tcp_settings(tcp);
    redis::Client::open(server)
}

/// A cheap round trip. `Resources::check_caches` sends it to each cache
/// server once, as `serve` starts. Readiness leaves caches out.
pub async fn ping_redis(connection: &RedisConnection) -> Result<(), RedisError> {
    let pinged = connection.clone();
    let ping = async move { pinged.send(&redis::cmd("PING").into()).await };
    connection.run(ping).await?.map(drop)
}

#[async_trait]
impl Cache for RedisCache {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        let mut command = redis::cmd("GET");
        command.arg(key);
        self.run(&self.reader, command, Self::CACHED_PATIENCE).await
    }

    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
        // Within u64: MAX_TTL is a year.
        let millis = u64::try_from(clamp(ttl).as_millis()).unwrap_or(u64::MAX);
        let mut command = redis::cmd("SET");
        command.arg(key).arg(value).arg("PX").arg(millis);
        self.run(&self.writer, command, Self::CACHED_PATIENCE).await
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        let mut command = redis::cmd("DEL");
        command.arg(key);
        self.run::<()>(&self.writer, command, Self::CACHED_PATIENCE)
            .await
    }
}

/// Puts `<namespace>:` in front of every key, so that modules sharing a
/// cache server never read or overwrite each other's entries. `framework`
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

/// Puts whom the task works for in front of every key, so that what a module
/// remembers for one tenant is never found for another
/// ([ADR 0220](../../../docs/adr/0220-keep-each-tenants-rows-apart.md)).
/// Once there are tenants, `framework` gives each module its cache this way,
/// but one whose tables are all the deployment's
/// ([`Resources::with_tenants`](crate::resources::Resources::with_tenants)).
///
/// Where nobody said whom the task works for, every call is an error, as a
/// statement is there: an adapter that caches then takes it for a miss.
pub struct PerTenant {
    inner: Arc<dyn Cache>,
}

impl PerTenant {
    pub fn new(inner: Arc<dyn Cache>) -> Self {
        Self { inner }
    }

    /// `key` with the tenant's id in front, or zeros for the deployment's
    /// own: every key has one, so that none can be taken for another's.
    fn key(key: &str) -> Result<String, AppError> {
        let whom = works_for().ok_or_else(|| {
            AppError::internal("nobody said whom this task works for, so whose entry is meant")
        })?;
        let id = whom.tenant().map_or(Uuid::nil(), TenantId::as_uuid);
        Ok(format!("{id}/{key}"))
    }
}

#[async_trait]
impl Cache for PerTenant {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
        self.inner.get(&Self::key(key)?).await
    }

    async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
        self.inner.set(&Self::key(key)?, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), AppError> {
        self.inner.delete(&Self::key(key)?).await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        io::{BufRead as _, BufReader, Read as _, Write as _},
        net::{Ipv4Addr, TcpListener, TcpStream},
        pin::pin,
        sync::{LazyLock, atomic::AtomicUsize},
        task::Poll,
    };

    use sentry::integrations::tracing::{BreadcrumbLayer, ErrorLayer};
    use tracing_subscriber::{
        Layer as _,
        filter::{LevelFilter, filter_fn},
        layer::SubscriberExt as _,
        registry::LookupSpan,
    };

    use crate::tenants::{Whom, working_for};

    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn a_refusal_is_an_error_that_the_server_sent_and_will_send_again() {
        for kind in [
            ErrorKind::Server(ServerErrorKind::NoPerm),
            ErrorKind::Server(ServerErrorKind::ResponseError),
            ErrorKind::Server(ServerErrorKind::NoScript),
            ErrorKind::Server(ServerErrorKind::CrossSlot),
            ErrorKind::Extension,
        ] {
            assert!(refused(&RedisError::from((kind, "refused"))), "{kind:?}");
        }
        for kind in [
            ErrorKind::Io,
            ErrorKind::AuthenticationFailed,
            ErrorKind::Server(ServerErrorKind::BusyLoading),
            ErrorKind::Server(ServerErrorKind::TryAgain),
            ErrorKind::Server(ServerErrorKind::ClusterDown),
            ErrorKind::Server(ServerErrorKind::MasterDown),
            ErrorKind::Server(ServerErrorKind::ReadOnly),
        ] {
            assert!(!refused(&RedisError::from((kind, "no answer"))), "{kind:?}");
        }
    }

    #[test]
    fn an_unchecked_command_names_the_variable_and_what_the_server_said() {
        let refused = Unchecked::Refused {
            cache: "IDENTITY_CACHE_URL".into(),
            error: "NOPERM no permissions".into(),
        };
        assert_eq!(
            refused.to_string(),
            "the cache at IDENTITY_CACHE_URL refused the command: NOPERM no permissions"
        );
        let no_answer = Unchecked::NoAnswer {
            cache: "CACHE_URL".into(),
            error: "no answer within 500ms".into(),
        };
        assert_eq!(
            no_answer.to_string(),
            "the cache at CACHE_URL did not answer: no answer within 500ms"
        );
    }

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

    /// What the client returns for a command that the server refuses, as
    /// it refuses one that an ACL does not allow.
    fn a_refusal() -> Reply<()> {
        Reply::of(Ok(Err(RedisError::from((
            ErrorKind::Server(ServerErrorKind::NoPerm),
            "no permissions",
        )))))
    }

    /// What the client returns for a command that gets no answer: a
    /// connection that fails, a reply that says to try again, or nothing
    /// within the timeout.
    fn no_answers() -> Vec<Reply<()>> {
        let mut replies: Vec<_> = [
            ErrorKind::Io,
            ErrorKind::AuthenticationFailed,
            ErrorKind::Server(ServerErrorKind::BusyLoading),
            ErrorKind::Server(ServerErrorKind::TryAgain),
            ErrorKind::Server(ServerErrorKind::ClusterDown),
            ErrorKind::Server(ServerErrorKind::MasterDown),
            ErrorKind::Server(ServerErrorKind::ReadOnly),
        ]
        .into_iter()
        .map(|kind| Reply::of(Ok(Err(RedisError::from((kind, "no answer"))))))
        .collect();
        // The redis crate knows no kind for `BUSY`, so it is an extension.
        replies.push(Reply::of(Ok(Err(::redis::make_extension_error(
            "BUSY".to_owned(),
            Some("Redis is busy running a script.".to_owned()),
        )))));
        replies.push(Reply::of(Err(RedisCache::TIMEOUT)));
        replies
    }

    #[test]
    fn a_value_or_a_refusal_is_an_answer_and_the_rest_none() {
        assert!(Reply::of(Ok(Ok(()))).answered());
        for kind in [
            ErrorKind::Server(ServerErrorKind::NoPerm),
            ErrorKind::Server(ServerErrorKind::ResponseError),
            ErrorKind::Server(ServerErrorKind::NoScript),
            ErrorKind::Extension,
        ] {
            let reply = Reply::<()>::of(Ok(Err(RedisError::from((kind, "refused")))));
            assert!(
                matches!(reply, Reply::Refused(_)) && reply.answered(),
                "{kind:?}: {reply:?}"
            );
        }
        for reply in no_answers() {
            assert!(
                matches!(reply, Reply::NoAnswer(_)) && !reply.answered(),
                "{reply:?}"
            );
        }
    }

    #[test]
    fn a_refused_command_starts_no_pause() {
        let breaker = Breaker::new(Duration::from_secs(5));

        assert_eq!(breaker.record(None, a_refusal().answered(), 1_000), None);

        assert_eq!(breaker.admit(1_001), Admission::Run, "the next is sent");
    }

    #[test]
    fn a_refused_probe_ends_the_outage_as_a_value_does() {
        let breaker = Breaker::new(Duration::from_secs(5));
        assert!(breaker.failed(0), "an outage starts");
        let Admission::Probe(outage) = breaker.admit(5_000) else {
            panic!("the pause has ended");
        };

        let turn = breaker.record(Some(outage), a_refusal().answered(), 5_001);

        assert_eq!(turn, Some(Turn::Ended));
        assert_eq!(breaker.admit(5_002), Admission::Run);
    }

    #[test]
    fn a_refusal_is_logged_at_most_once_a_pause() {
        let breaker = Breaker::new(Duration::from_secs(5));

        assert!(breaker.refusal(1_000), "the first is logged");
        assert!(!breaker.refusal(1_000));
        assert!(!breaker.refusal(5_999), "none within a pause of it");
        assert!(breaker.refusal(6_000), "then the first a pause later");
        assert!(!breaker.refusal(6_001));
    }

    #[test]
    fn a_logged_refusal_neither_pauses_the_server_nor_changes_an_outage() {
        let breaker = Breaker::new(Duration::from_secs(5));
        assert!(breaker.refusal(0));
        assert_eq!(breaker.admit(1), Admission::Run, "no pause");

        assert!(breaker.failed(1_000), "an outage starts, and is logged");
        // A command sent before the outage, refused after it started.
        assert!(breaker.refusal(5_000), "a pause after the last logged");
        assert_eq!(breaker.record(None, true, 5_000), None, "ends nothing");
        assert_eq!(breaker.admit(5_001), Admission::Skip, "the pause goes on");
        let Admission::Probe(outage) = breaker.admit(6_000) else {
            panic!("the pause has ended");
        };
        assert!(!breaker.refusal(6_001), "the refused probe, within a pause");
        assert_eq!(
            breaker.record(Some(outage), true, 6_001),
            Some(Turn::Ended),
            "still ends the outage, as a value does"
        );
        assert_eq!(breaker.admit(6_002), Admission::Run);
    }

    #[test]
    fn no_answer_starts_a_pause_and_keeps_it_when_it_is_the_probes() {
        for reply in no_answers() {
            let breaker = Breaker::new(Duration::from_secs(5));

            let turn = breaker.record(None, reply.answered(), 1_000);

            assert_eq!(turn, Some(Turn::Started), "{reply:?}");
            assert_eq!(breaker.admit(1_001), Admission::Skip, "{reply:?}");
            let Admission::Probe(outage) = breaker.admit(6_000) else {
                panic!("the pause has ended: {reply:?}");
            };
            let turn = breaker.record(Some(outage), reply.answered(), 6_001);
            assert_eq!(turn, None, "the same outage: {reply:?}");
            assert_eq!(breaker.admit(11_000), Admission::Skip, "{reply:?}");
            assert_eq!(breaker.admit(11_001), Admission::Probe(outage), "{reply:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_redis_that_is_down_costs_one_timeout_then_nothing_for_a_while() {
        // Nothing listens on port 1.
        let cache = on(redis_connection("redis://127.0.0.1:1"));

        let started = tokio::time::Instant::now();
        let first = cache.get("key").await;
        let failed_in = started.elapsed().as_millis();
        let second = cache.set("key", b"value", MINUTE).await;
        let both_failed_in = started.elapsed().as_millis();

        assert!(first.is_err() && second.is_err());
        assert!(failed_in <= 500, "{failed_in} ms");
        assert_eq!(both_failed_in, failed_in, "it waited for nothing");
        let message = format!("{:?}", second.unwrap_err());
        assert!(message.contains("TEST_CACHE_URL is paused"), "{message}");
    }

    /// A command waits for no longer than its limit in all: not for that
    /// limit to connect, again to connect once more, then again for an
    /// answer.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_says_nothing_costs_one_timeout() {
        let (_silent, url) = silent();
        let cache = on(redis_connection(&url));

        let started = tokio::time::Instant::now();
        let answer = cache.get("key").await;

        assert!(answer.is_err());
        assert_eq!(started.elapsed().as_millis(), 500);
    }

    /// The same where the connection lives apart, by its own thread's clock,
    /// which no test stops: so its limit is long beside what may hold up the
    /// machine.
    #[tokio::test]
    async fn a_server_that_says_nothing_costs_one_timeout_on_a_connection_apart() {
        let (_silent, url) = silent();
        let limit = Duration::from_secs(2);
        let apart = client(&url).and_then(|client| RedisConnection::open(client, true, limit));
        let cache = on(apart);

        let started = Instant::now();
        let answer = cache.get("key").await;
        let failed_in = started.elapsed();

        assert!(answer.is_err());
        assert!(failed_in < 2 * limit, "{failed_in:?}");
    }

    /// The password of a [`FakeServer`]'s URL, which no log may show.
    const PASSWORD: &str = "hunter2";

    /// A key, which no log may show either.
    const KEY: &str = "test:refused:customer-exists";

    /// A server that speaks Redis's protocol and answers each command as it
    /// is told, by the command's name in capitals: but `AUTH` with `OK`,
    /// whatever the password, and the `CLIENT SETINFO` that the client
    /// sends as it connects with an error, which the client ignores. It
    /// counts the other commands, and the connections.
    pub(crate) struct FakeServer {
        /// Its URL, with a user and [`PASSWORD`].
        pub(crate) url: String,
        sent: Arc<AtomicUsize>,
        connections: Arc<AtomicUsize>,
    }

    impl FakeServer {
        /// One that refuses every command, as one whose ACL lets its user
        /// run none does.
        fn refusing() -> Self {
            Self::answering(no_permissions)
        }

        pub(crate) fn answering(answer: fn(&str) -> String) -> Self {
            Self::taken_over(answer, answer)
        }

        /// The URL of a primary that another server has taken over from:
        /// the first connection stays with the server that was the primary,
        /// which answers as `replica` says, and each later one goes to the
        /// new one, which answers as `primary` says.
        fn taken_over(replica: fn(&str) -> String, primary: fn(&str) -> String) -> Self {
            Self::taken_over_after(usize::MAX, replica, primary)
        }

        /// The same behind a proxy, which moves the first connection on to
        /// the new one too, once `replica` has answered so many commands.
        fn taken_over_after(
            commands: usize,
            replica: fn(&str) -> String,
            primary: fn(&str) -> String,
        ) -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
            let port = listener.local_addr().expect("a bound address").port();
            let sent = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&sent);
            let connections = Arc::new(AtomicUsize::new(0));
            let connected = Arc::clone(&connections);
            std::thread::spawn(move || {
                for client in listener.incoming().map_while(Result::ok) {
                    let first = connected.fetch_add(1, Ordering::SeqCst) == 0;
                    let by_replica = if first { commands } else { 0 };
                    let answer = move |nth| if nth < by_replica { replica } else { primary };
                    let counted = Arc::clone(&counted);
                    std::thread::spawn(move || serve(client, answer, &counted));
                }
            });
            Self {
                url: format!("redis://bento:{PASSWORD}@127.0.0.1:{port}"),
                sent,
                connections,
            }
        }

        /// A cache on it, named by its variable, as `framework` names one, over
        /// a [`patient_redis_connection`].
        fn cache(&self) -> RedisCache {
            on(patient_redis_connection(&self.url))
        }

        /// The same, over a connection that lives on [`APART`].
        fn cache_apart(&self) -> RedisCache {
            on(client(&self.url).and_then(|client| RedisConnection::open(client, true, PATIENT)))
        }

        /// How many of the cache's commands it was sent.
        fn sent(&self) -> usize {
            self.sent.load(Ordering::SeqCst)
        }

        /// How many connections were made to it.
        pub(crate) fn connections(&self) -> usize {
            self.connections.load(Ordering::SeqCst)
        }
    }

    /// A cache on `connection`.
    fn on(connection: Result<RedisConnection, RedisError>) -> RedisCache {
        let connection = connection.expect("a valid URL");
        RedisCache::new("TEST_CACHE_URL", connection.clone(), connection)
    }

    /// What a server answers a command that its ACL does not let its user
    /// run.
    fn no_permissions(name: &str) -> String {
        format!(
            "-NOPERM User bento has no permissions to run the '{}' command\r\n",
            name.to_ascii_lowercase()
        )
    }

    /// Answers `client`, for a [`FakeServer`], until it goes: each of its
    /// commands as `answer` says for how many came before it.
    fn serve(client: TcpStream, answer: impl Fn(usize) -> fn(&str) -> String, sent: &AtomicUsize) {
        let Ok(mut replies) = client.try_clone() else {
            return;
        };
        let mut commands = BufReader::new(client);
        let mut nth = 0;
        while let Some(name) = next_command(&mut commands) {
            let reply = match name.as_str() {
                "AUTH" => "+OK\r\n".to_owned(),
                "CLIENT" => no_permissions(&name),
                _ => {
                    sent.fetch_add(1, Ordering::SeqCst);
                    nth += 1;
                    answer(nth - 1)(&name)
                }
            };
            if replies.write_all(reply.as_bytes()).is_err() {
                return;
            }
        }
    }

    /// The name of the next command on `client`, an array of bulk strings,
    /// in capitals; `None` once the client has gone.
    fn next_command(client: &mut BufReader<TcpStream>) -> Option<String> {
        let count: usize = next_line(client)?.strip_prefix('*')?.parse().ok()?;
        let arguments = (0..count)
            .map(|_| next_bulk(client))
            .collect::<Option<Vec<_>>>()?;
        Some(arguments.first()?.to_ascii_uppercase())
    }

    /// The next line on `client`, without its end; `None` once it has gone.
    fn next_line(client: &mut BufReader<TcpStream>) -> Option<String> {
        let mut line = String::new();
        match client.read_line(&mut line) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(line.trim_end().to_owned()),
        }
    }

    /// The next bulk string on `client`, as text.
    fn next_bulk(client: &mut BufReader<TcpStream>) -> Option<String> {
        let length: usize = next_line(client)?.strip_prefix('$')?.parse().ok()?;
        let mut bytes = vec![0_u8; length + 2];
        client.read_exact(&mut bytes).ok()?;
        bytes.truncate(length);
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// `cache`, with a clock that reads a pause later: to the breaker that
    /// they share, a pause has passed.
    fn a_pause_later(cache: &RedisCache) -> RedisCache {
        RedisCache {
            started: cache
                .started
                .checked_sub(RedisCache::PAUSE)
                .expect("this machine has run for longer than a pause"),
            ..cache.clone()
        }
    }

    /// The fields of each WARN logged in a future that has its
    /// [`subscriber`](Self::subscriber), as text.
    #[derive(Clone, Default)]
    struct Warnings(Arc<Mutex<Vec<Fields>>>);

    /// An event's fields, by name.
    type Fields = Vec<(&'static str, String)>;

    /// Two subscribers that listen to everything, and do nothing with it.
    /// `tracing` asks who listens to a call site once, as it is first
    /// reached, and keeps the answer. While the process has one subscriber,
    /// it asks only the thread that gets there, which may be another test's,
    /// without any: the WARN would then be lost to the test that looks for
    /// it. With these it asks them all.
    static LISTENERS: LazyLock<[tracing::Dispatch; 2]> =
        LazyLock::new(|| [(); 2].map(|()| tracing::Dispatch::new(tracing_subscriber::registry())));

    impl Warnings {
        fn subscriber(&self) -> impl tracing::Subscriber + Send + Sync + use<> {
            LazyLock::force(&LISTENERS);
            tracing_subscriber::registry().with(self.clone())
        }

        fn logged(&self) -> Vec<Fields> {
            self.0.lock().expect("no test panicked holding it").clone()
        }

        /// Hears the refusals logged from now on, in a future that has its
        /// subscriber. The line that logs them asks only once in a process
        /// whether anyone listens, when it is first reached, and that may
        /// have been in a test where nobody does. So this has a command
        /// refused, then has every such line ask again.
        async fn hear_refusals(&self) {
            let server = FakeServer::refusing();
            assert!(server.cache().get(KEY).await.is_err());
            tracing::callsite::rebuild_interest_cache();
            self.0.lock().expect("no test panicked holding it").clear();
        }
    }

    impl<S> tracing_subscriber::Layer<S> for Warnings
    where
        S: tracing::Subscriber + for<'a> LookupSpan<'a>,
    {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            context: tracing_subscriber::layer::Context<'_, S>,
        ) {
            if *event.metadata().level() == tracing::Level::WARN {
                let mut fields = Recorded::default();
                event.record(&mut fields);
                if let Some(span) = context.event_span(event) {
                    fields.0.push(("in", span.name().to_owned()));
                }
                self.0
                    .lock()
                    .expect("no test panicked holding it")
                    .push(fields.0);
            }
        }
    }

    #[derive(Default)]
    struct Recorded(Fields);

    impl tracing::field::Visit for Recorded {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
            self.0.push((field.name(), format!("{value:?}")));
        }
    }

    /// The value of the field called `name`.
    fn field<'a>(fields: &'a Fields, name: &str) -> Option<&'a str> {
        fields
            .iter()
            .find(|(field, _)| *field == name)
            .map(|(_, value)| value.as_str())
    }

    /// Checks that `fields` are those of the WARN of a command that the
    /// server refused: they name the variable and what the server answered,
    /// and show neither the URL, its password nor the key.
    fn assert_a_refusal(fields: &Fields, server: &FakeServer) {
        assert!(
            field(fields, "message").is_some_and(|message| message.contains("refused")),
            "{fields:?}"
        );
        assert_eq!(field(fields, "cache"), Some("TEST_CACHE_URL"), "{fields:?}");
        assert!(
            field(fields, "error").is_some_and(|error| error.contains("no permissions")),
            "{fields:?}"
        );
        for (name, value) in fields {
            for hidden in [server.url.as_str(), PASSWORD, KEY] {
                assert!(!value.contains(hidden), "{name} shows {hidden:?}: {value}");
            }
        }
    }

    /// A command that the server refuses, as an ACL may refuse a module's
    /// cache its `GET` and `SET`, is logged at WARN, since an adapter that
    /// caches logs its cache's errors only at DEBUG: once a pause at most,
    /// by the variable that names the server. It is sent, as is each after
    /// it: nothing pauses.
    #[tokio::test]
    async fn a_refused_command_is_logged_once_a_pause_by_its_variable_and_pauses_nothing() {
        let server = FakeServer::refusing();
        let cache = server.cache();
        let later = a_pause_later(&cache);
        let warnings = Warnings::default();

        async {
            warnings.hear_refusals().await;
            let request = tracing::info_span!("request");
            assert!(cache.get(KEY).instrument(request).await.is_err());
            assert_eq!(warnings.logged().len(), 1, "the first refusal is logged");
            let place = field(&warnings.logged()[0], "in").map(str::to_owned);
            assert_eq!(place.as_deref(), Some("request"), "in its caller's span");
            assert!(cache.set(KEY, b"1", MINUTE).await.is_err());
            assert_eq!(warnings.logged().len(), 1, "none within a pause of it");
            assert!(later.get(KEY).await.is_err());
            assert_eq!(warnings.logged().len(), 2, "then the first a pause later");
        }
        .with_subscriber(warnings.subscriber())
        .await;

        assert_eq!(server.sent(), 3, "each command was sent: none skipped");
        for fields in warnings.logged() {
            assert_a_refusal(&fields, &server);
        }
    }

    /// The probe of an outage that the server refuses is sent once, and
    /// ends the outage, as a value does: logging the refusal changes
    /// neither.
    #[tokio::test]
    async fn a_refused_probe_is_sent_once_ends_the_outage_and_is_logged() {
        let server = FakeServer::refusing();
        let cache = server.cache();
        let later = a_pause_later(&cache);
        assert!(cache.breaker.failed(cache.now()), "an outage starts");
        let warnings = Warnings::default();

        async {
            warnings.hear_refusals().await;
            assert!(cache.get(KEY).await.is_err(), "skipped during the pause");
            assert!(later.get(KEY).await.is_err(), "the probe, refused");
        }
        .with_subscriber(warnings.subscriber())
        .await;

        assert_eq!(server.sent(), 1, "only the probe was sent, once");
        assert_eq!(
            later.breaker.admit(later.now()),
            Admission::Run,
            "the outage has ended"
        );
        let logged = warnings.logged();
        let [refusal] = logged.as_slice() else {
            panic!("expected one WARN, got {logged:?}");
        };
        assert_a_refusal(refusal, &server);
    }

    /// A request's error report has what the cache logged as the request
    /// waited, though each command runs in a task of its own, and on a
    /// connection apart on another thread.
    #[test]
    fn an_error_report_has_what_the_cache_logged_for_its_request() {
        LazyLock::force(&LISTENERS);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        for apart in [false, true] {
            let server = FakeServer::refusing();
            let request = async {
                let cache = if apart {
                    server.cache_apart()
                } else {
                    server.cache()
                };
                assert!(cache.get(KEY).await.is_err());
                tracing::error!("the request failed");
            };
            // As `telemetry` sets them up: a WARN goes with the next ERROR.
            let warned = filter_fn(|event| *event.level() == tracing::Level::WARN);
            let reported = tracing_subscriber::registry()
                .with(BreadcrumbLayer::new().with_filter(warned))
                .with(ErrorLayer::new().with_filter(LevelFilter::ERROR));

            let events = sentry::test::with_captured_events(|| {
                let none = tracing::Span::none();
                let request = telemetry::report_errors("GET /orders", &[], &none, request);
                runtime.block_on(request.with_subscriber(reported));
            });

            let [event] = events.as_slice() else {
                panic!("expected one event, got {events:?}");
            };
            let logged = event.breadcrumbs.iter();
            let logged: Vec<_> = logged
                .filter_map(|crumb| crumb.message.as_deref())
                .collect();
            assert!(
                matches!(logged[..], [refusal] if refusal.starts_with("the cache refused")),
                "{logged:?}"
            );
        }
    }

    /// A command whose connection is lost before its answer comes is sent
    /// again on a new one, once, and starts no pause.
    #[tokio::test]
    async fn a_command_whose_connection_is_lost_is_sent_again() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let port = listener.local_addr().expect("a bound address").port();
        let sent = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&sent);
        // Closes the first connection as a command comes, and answers on
        // the next.
        std::thread::spawn(move || {
            for (earlier, client) in listener.incoming().map_while(Result::ok).enumerate() {
                let mut replies = client.try_clone().expect("the same socket");
                let mut commands = BufReader::new(client);
                while let Some(name) = next_command(&mut commands) {
                    if name != "CLIENT" {
                        counted.fetch_add(1, Ordering::SeqCst);
                        if earlier == 0 {
                            break;
                        }
                    }
                    replies.write_all(b"+OK\r\n").expect("the client is there");
                }
            }
        });
        let cache = on(patient_redis_connection(&format!(
            "redis://127.0.0.1:{port}"
        )));

        let answer = cache.command::<String>(::redis::cmd("PING")).await;

        assert_eq!(answer.expect("an answer, on the new connection"), "OK");
        assert_eq!(sent.load(Ordering::SeqCst), 2, "it was sent twice");
        assert_eq!(cache.breaker.admit(cache.now()), Admission::Run, "no pause");
    }

    /// A command's time starts when it is sent, once it has a place, however
    /// long it waited for one.
    #[tokio::test(start_paused = true)]
    async fn a_commands_time_starts_when_it_is_sent() {
        let server = FakeServer::answering(as_a_primary);
        let cache = on(redis_connection(&server.url));
        let taken = take_every_place(&cache);

        let answer = cache.command::<String>(::redis::cmd("GET"));
        let later = async {
            tokio::time::sleep(RedisCache::TIMEOUT * 2).await;
            // The server answers by the real clock.
            tokio::time::resume();
            drop(taken);
        };
        let (answer, ()) = tokio::join!(answer, later);

        assert_eq!(answer.expect("the server's answer"), "value");
    }

    /// Each gets a place in its turn, which the one before it leaves.
    #[tokio::test]
    async fn of_many_commands_sent_at_once_none_fails() {
        let cache = FakeServer::answering(as_a_primary).cache();

        let answers = at_once(12 * RedisCache::MOST_AT_ONCE, &cache).await;

        assert!(answers.iter().all(Result::is_ok), "{answers:?}");
        let free = cache.writer.0.places.available_permits();
        assert_eq!(free, RedisCache::MOST_AT_ONCE, "each place is free again");
    }

    /// Those that wait for a place when the server stops answering fail with
    /// those that have one, not a timeout later.
    #[tokio::test(start_paused = true)]
    async fn an_outage_fails_the_commands_that_wait_for_a_place_too() {
        let (_silent, url) = silent();
        let cache = on(redis_connection(&url));

        let started = tokio::time::Instant::now();
        let answers = at_once(3 * RedisCache::MOST_AT_ONCE, &cache).await;

        assert!(answers.iter().all(Result::is_err), "{answers:?}");
        assert_eq!(started.elapsed().as_millis(), 500);
    }

    /// A command waits for no place during a pause, though the commands sent
    /// before it began still have them all.
    #[tokio::test]
    async fn a_command_fails_at_once_during_a_pause_though_no_place_is_free() {
        let cache = FakeServer::answering(as_a_primary).cache();
        let _taken = take_every_place(&cache);
        assert!(cache.breaker.failed(cache.now()), "a pause starts");

        let answer = tokio::time::timeout(RedisCache::TIMEOUT, cache.get(KEY)).await;

        let error = answer.expect("it waits for nothing").unwrap_err();
        assert!(format!("{error:?}").contains("is paused"), "{error:?}");
    }

    /// A command that gets no place waits for one for a while only: a cached
    /// value, whose adapter takes giving up for a miss, for far less long
    /// than a command, to whose adapter it is an error. Then it fails alone,
    /// which is logged once a pause.
    #[tokio::test(start_paused = true)]
    async fn a_command_gives_up_when_it_gets_no_place() {
        /// What `asked` failed with, and after how many milliseconds.
        async fn timed<T: fmt::Debug>(
            asked: impl Future<Output = Result<T, AppError>>,
        ) -> (String, u128) {
            let since = tokio::time::Instant::now();
            let error = asked.await.expect_err("no place is free");
            (format!("{error:?}"), since.elapsed().as_millis())
        }
        let cache = FakeServer::answering(as_a_primary).cache();
        let _taken = take_every_place(&cache);
        let warnings = Warnings::default();

        let gave_up = async {
            [
                timed(cache.get(KEY)).await,
                timed(cache.set(KEY, b"1", MAX_TTL)).await,
                timed(cache.delete(KEY)).await,
                timed(cache.command::<()>(::redis::cmd("PING"))).await,
            ]
        }
        .with_subscriber(warnings.subscriber())
        .await;

        let after = gave_up.each_ref().map(|(_, after)| *after);
        assert_eq!(after, [50, 50, 50, 2_000], "of each kind");
        for (error, _) in &gave_up {
            assert!(error.contains("no place"), "{error}");
        }
        assert_eq!(cache.breaker.admit(cache.now()), Admission::Run, "no pause");
        let logged = warnings.logged();
        let [crowd] = logged.as_slice() else {
            panic!("expected one WARN, got {logged:?}");
        };
        assert_eq!(field(crowd, "cache"), Some("TEST_CACHE_URL"), "{crowd:?}");
        assert!(
            field(crowd, "message").is_some_and(|message| message.contains("behind others")),
            "{crowd:?}"
        );
    }

    /// What is sent runs to its end when whoever asked for it leaves, as a
    /// caller that hangs up does: here a probe, whose answer ends the outage
    /// all the same. It keeps its place until then, and what was to follow
    /// from its answer does.
    #[tokio::test]
    async fn a_command_runs_to_its_end_though_its_caller_leaves() {
        /// The server answers once the test has come to this too.
        static LEFT: std::sync::Barrier = std::sync::Barrier::new(2);
        let once_its_caller_left = |_: &str| {
            LEFT.wait();
            bulk("value")
        };
        for apart in [false, true] {
            let server = FakeServer::answering(once_its_caller_left);
            let cache = if apart {
                server.cache_apart()
            } else {
                server.cache()
            };
            let later = a_pause_later(&cache);
            assert!(cache.breaker.failed(cache.now()), "an outage starts");
            let free = || cache.writer.0.places.available_permits();
            let followed = Arc::new(Mutex::new(None));
            let follows = Arc::clone(&followed);
            let then = move |answer: Result<String, AppError>| {
                *follows.lock().expect("no panic") = answer.ok();
            };

            tokio::select! {
                biased;
                () = until(|| server.sent() == 1) => {}
                answer = later.command_then(get(KEY), then) => {
                    panic!("before the server's answer: {answer:?}")
                }
            }
            let free_as_it_left = free();
            LEFT.wait();

            assert_eq!(free_as_it_left, RedisCache::MOST_AT_ONCE - 1, "{apart}");
            until(|| !later.breaker.is_paused(later.now())).await;
            until(|| free() == RedisCache::MOST_AT_ONCE).await;
            let value = || followed.lock().expect("no panic").clone();
            until(|| value().as_deref() == Some("value")).await;
        }
    }

    /// One that waits for its place goes with whoever asked for it: nothing
    /// is sent for callers that have left, however many they were, and the
    /// line is shorter for the others.
    #[tokio::test]
    async fn a_command_that_waits_for_its_place_goes_with_its_caller() {
        for apart in [false, true] {
            let server = FakeServer::answering(as_a_primary);
            let cache = if apart {
                server.cache_apart()
            } else {
                server.cache()
            };
            let taken = take_every_place(&cache);

            let waits = cache.command_then(get(KEY), |_: Result<String, AppError>| ());
            let left = tokio::time::timeout(Duration::from_millis(20), waits).await;
            drop(taken);
            let next = cache.get(KEY).await;

            assert!(left.is_err(), "it had no place");
            assert_eq!(next.expect("an answer").as_deref(), Some(&b"value"[..]));
            assert_eq!(server.sent(), 1, "only the next one was sent: {apart}");
        }
    }

    /// Waits until `is_so`, for less long than a pause lasts.
    async fn until(is_so: impl Fn() -> bool) {
        let wait = async {
            while !is_so() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let waited = tokio::time::timeout(RedisCache::PAUSE / 2, wait).await;
        waited.expect("it is so in time");
    }

    /// What `count` commands, all sent at once, are answered.
    async fn at_once(count: usize, cache: &RedisCache) -> Vec<Result<String, AppError>> {
        let commands = (0..count).map(|_| {
            let cache = cache.clone();
            async move { cache.command(::redis::cmd("GET")).await }
        });
        let commands = commands.collect::<tokio::task::JoinSet<_>>();
        commands.join_all().await
    }

    /// Takes every place of the connection that `cache` writes to.
    fn take_every_place(cache: &RedisCache) -> OwnedSemaphorePermit {
        let every_place = u32::try_from(RedisCache::MOST_AT_ONCE).unwrap();
        let places = Arc::clone(&cache.writer.0.places);
        places.try_acquire_many_owned(every_place).unwrap()
    }

    /// A server that accepts connections, as the system does for it, and
    /// says nothing on them, for as long as the listener lives; and its URL.
    fn silent() -> (TcpListener, String) {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("a free port");
        let address = listener.local_addr().expect("a bound address");
        (listener, format!("redis://{address}"))
    }

    /// What `work` returns on `runtime`, of one thread, while a flood keeps
    /// that thread busy. Each turn polls `work` once; the thread is then
    /// away for `busy`, as a flood's requests would keep it; and only then
    /// does the runtime run once: the tasks that are ready, such as those
    /// that `work` spawned, up to its event interval, 61 by default; then
    /// one look at the network and the timers. Tasks woken by that look run
    /// at the next turn, after the next wait. A command needs a few turns
    /// there: one to be sent, others for its answer to be read, and to
    /// reach who asked.
    ///
    /// The thread waits between turns, outside the runtime. That holds up
    /// everything on it as a flood would, and blocks no async code. A wake
    /// that `work` leaves for the runtime's next pause, as `yield_now` does,
    /// is lost: `work` is polled at each turn anyway, but a future in it that
    /// is polled only once woken, such as one of a `FuturesUnordered`, would
    /// wait for ever.
    pub(crate) fn on_a_busy_runtime<T>(
        runtime: &Runtime,
        busy: Duration,
        work: impl Future<Output = T>,
    ) -> T {
        let mut work = pin!(work);
        loop {
            // `block_on` polls its own future before anything else on the
            // runtime, and returns once that is ready, as this one is at
            // once.
            let polled = runtime.block_on(std::future::poll_fn(|context| {
                Poll::Ready(work.as_mut().poll(context))
            }));
            if let Poll::Ready(output) = polled {
                return output;
            }
            std::thread::sleep(busy);
            runtime.block_on(tokio::task::yield_now());
        }
    }

    /// What keeps the runtime that serves requests busy, such as refusing a
    /// flood, holds up no command on a connection apart.
    #[test]
    fn a_busy_runtime_holds_up_no_command_on_a_connection_apart() {
        let server = FakeServer::answering(as_a_primary);
        let cache = on(redis_connection_apart(&server.url));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");

        let command = cache.command::<String>(::redis::cmd("GET"));
        let answer = on_a_busy_runtime(&runtime, RedisCache::TIMEOUT, command);

        assert_eq!(answer.expect("the server's answer"), "value");
    }

    /// Nor one that waits there for its place: it is sent as soon as one is
    /// free, not at the busy runtime's next turn, which would leave places
    /// empty while a flood of commands waits for them.
    #[test]
    fn a_busy_runtime_holds_up_no_command_that_waits_for_its_place() {
        let server = FakeServer::answering(as_a_primary);
        let cache = server.cache_apart();
        let taken = take_every_place(&cache);
        let (answered, answers) = std::sync::mpsc::channel();
        let then = move |answer: Result<String, AppError>| {
            answered.send(answer.ok()).expect("the test waits for it");
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");

        let mut waits = pin!(cache.command_then(get(KEY), then));
        let too_early = runtime
            .block_on(async { tokio::time::timeout(Duration::from_millis(20), &mut waits).await });
        drop(taken);
        // The runtime has no turn meanwhile: its only thread waits here,
        // outside it.
        let answer = answers.recv_timeout(RedisCache::PATIENCE);

        assert!(too_early.is_err(), "it had no place");
        assert_eq!(answer, Ok(Some("value".to_owned())));
    }

    /// Whichever runtime first uses a connection apart, and in whatever way,
    /// it does not live there: it is the same one once that runtime is gone.
    #[test]
    fn a_connection_apart_outlives_the_runtime_that_first_used_it() {
        let server = FakeServer::answering(as_a_primary);
        let cache = server.cache_apart();
        let runtime = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime")
        };

        let pinged = runtime().block_on(ping_redis(&cache.writer));
        let checked = runtime().block_on(cache.check::<String>(::redis::cmd("GET")));
        let answer = runtime().block_on(cache.command::<String>(::redis::cmd("GET")));

        assert!(pinged.is_ok(), "{pinged:?}");
        assert_eq!(checked, Ok("value".to_owned()));
        assert_eq!(answer.expect("the server's answer"), "value");
        assert_eq!(server.connections(), 1);
    }

    /// The kernel asks the server of a connection that nothing uses whether
    /// it is still there. `/proc/net/tcp` shows an open connection as `01`,
    /// that timer as `02`, and after how many hundredths of a second it ends.
    /// Those of a server that had this port before may still show, closed.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_connection_that_nothing_uses_is_kept_alive() {
        let server = FakeServer::refusing();
        let cache = server.cache();
        let answer = cache.command::<()>(::redis::cmd("PING")).await;
        assert!(answer.is_err(), "the server refuses it, once connected");
        let port: u16 = server
            .url
            .rsplit(':')
            .next()
            .and_then(|port| port.parse().ok())
            .expect("a port");

        let sockets = std::fs::read_to_string("/proc/self/net/tcp").expect("the sockets");

        let remote = format!("0100007F:{port:04X}");
        let timers: Vec<&str> = sockets
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>())
            .filter(|fields| fields.get(2..4) == Some(&[remote.as_str(), "01"]))
            .filter_map(|fields| fields.get(5).copied())
            .collect();
        // Listed more than once when others come and go as this reads.
        assert!(!timers.is_empty(), "the connection is open");
        for timer in timers {
            let left = timer.strip_prefix("02:").expect("a keepalive timer");
            let left = u64::from_str_radix(left, 16).expect("hexadecimal");
            assert!(left * 10 <= 60_000, "{left} hundredths of a second");
        }
    }

    /// A run's id, as Redis and Valkey draw one.
    const RUN: &str = "76d28e55bcf34d0f8a2b1c6e9d7f40a1b2c3d4e5";

    /// The run of the primary that the one of [`RUN`] took over from.
    const RUN_BEFORE: &str = "e55bcf34d0f8a2b1c6e9d7f40a1b2c3d4e576d28";

    #[test]
    fn the_run_id_is_read_from_what_info_answers() {
        let info = format!(
            "# Server\r\nredis_version:7.0.15\r\nprocess_id:1\r\nrun_id:{RUN}\r\ntcp_port:6379\r\n"
        );
        assert_eq!(run_id(&info).as_deref(), Some(RUN));

        for without in [
            "",
            "# Server\r\nredis_version:7.0.15\r\n",
            "# Server\r\nrun_id:\r\n",
        ] {
            assert_eq!(run_id(without), None, "{without:?}");
        }
        assert_eq!(run_id(&format!("old_run_id:{RUN}\r\n")), None);
    }

    /// A text that no server draws at random is one that another run may
    /// have too, as where a service fills the field in.
    #[test]
    fn a_run_id_that_cannot_have_been_drawn_at_random_names_no_run() {
        let zeros = "0".repeat(40);
        let not_hexadecimal = RUN.replace('7', "g");
        let too_long = format!("{RUN}7");
        let too_short = RUN.trim_end_matches('5');
        for placeholder in [
            "0",
            "unknown",
            "redis",
            zeros.as_str(),
            not_hexadecimal.as_str(),
            too_long.as_str(),
            too_short,
        ] {
            let info = format!("# Server\r\nrun_id:{placeholder}\r\n");
            assert_eq!(run_id(&info), None, "{placeholder}");
        }
    }

    /// The command that the tests of a run's id send with it.
    fn get(key: &str) -> Cmd {
        let mut command = ::redis::cmd("GET");
        command.arg(key);
        command
    }

    /// `text`, as a bulk string.
    fn bulk(text: &str) -> String {
        format!("${}\r\n{text}\r\n", text.len())
    }

    /// A server that does not say which run of it answers cannot be told
    /// from one that restarted: nothing that it answered is returned, and a
    /// check calls it a refusal. It answered, so nothing pauses.
    #[tokio::test]
    async fn a_server_that_names_no_run_is_an_error_and_to_a_check_a_refusal() {
        let server = FakeServer::answering(|name| match name {
            "INFO" => bulk("# Server\r\nredis_version:7.0.15\r\n"),
            _ => bulk("value"),
        });
        let cache = server.cache();

        for _ in 0..2 {
            let answer = cache.command_with_run_id::<String>(get(KEY)).await;
            let error = format!("{:?}", answer.expect_err("no run is named"));
            assert!(
                error.contains("TEST_CACHE_URL") && error.contains(NO_RUN_ID),
                "{error}"
            );
        }
        let checked = cache.check_with_run_id::<String>(get(KEY)).await;

        assert_eq!(server.sent(), 9, "each three were sent: none skipped");
        assert_eq!(
            checked,
            Err(Unchecked::Refused {
                cache: "TEST_CACHE_URL".into(),
                error: NO_RUN_ID.into(),
            })
        );
    }

    /// An ACL may refuse `INFO` alone, which is one of the `@dangerous`
    /// commands: they then fail together, as one refused command does.
    #[tokio::test]
    async fn a_server_that_refuses_info_refuses_the_command_with_it() {
        let server = FakeServer::answering(|name| match name {
            "INFO" => no_permissions(name),
            _ => bulk("value"),
        });
        let cache = server.cache();

        for _ in 0..2 {
            let answer = cache.command_with_run_id::<String>(get(KEY)).await;
            let error = format!("{:?}", answer.expect_err("INFO is refused"));
            assert!(
                error.contains("refused the command") && error.contains("'info'"),
                "{error}"
            );
        }
        let checked = cache.check_with_run_id::<String>(get(KEY)).await;

        assert_eq!(server.sent(), 9, "each three were sent: none skipped");
        assert!(
            matches!(&checked, Err(Unchecked::Refused { error, .. }) if error.contains("'info'")),
            "{checked:?}"
        );
    }

    /// `BUSY` says to try again to a pipeline as to one command, though the
    /// redis crate gives a pipeline's error no code.
    #[tokio::test]
    async fn a_busy_server_does_not_answer_a_command_with_its_run_and_pauses() {
        let server = FakeServer::answering(|_| {
            "-BUSY Redis is busy running a script. You can only call SCRIPT KILL.\r\n".to_owned()
        });
        let cache = server.cache();

        let checked = cache.check_with_run_id::<String>(get(KEY)).await;
        let first = cache.command_with_run_id::<String>(get(KEY)).await;
        let second = cache.command_with_run_id::<String>(get(KEY)).await;

        assert!(
            matches!(&checked, Err(Unchecked::NoAnswer { error, .. }) if error.contains("BUSY")),
            "{checked:?}"
        );
        assert_eq!(server.sent(), 6, "the last three were not sent");
        let first = format!("{:?}", first.expect_err("busy"));
        assert!(
            first.contains("failed") && first.contains("BUSY"),
            "{first}"
        );
        let second = format!("{:?}", second.expect_err("paused"));
        assert!(second.contains("is paused"), "{second}");
    }

    /// What a server answers either `INFO` with: its role and its run.
    fn info(role: &str, run_id: &str) -> String {
        bulk(&format!(
            "# Replication\r\nrole:{role}\r\n# Server\r\nrun_id:{run_id}\r\n"
        ))
    }

    /// How a primary answers the commands that these tests send.
    pub(crate) fn as_a_primary(name: &str) -> String {
        match name {
            "INFO" => info("master", RUN),
            "SET" => "+OK\r\n".to_owned(),
            _ => bulk("value"),
        }
    }

    /// How the primary before it did, until that one took over.
    fn as_the_primary_before(name: &str) -> String {
        match name {
            "INFO" => info("master", RUN_BEFORE),
            _ => as_a_replica(name),
        }
    }

    /// How a replica answers them, a server that was the primary: it reads,
    /// but what it holds is old, and refuses to write.
    fn as_a_replica(name: &str) -> String {
        match name {
            "INFO" => info("slave", RUN_BEFORE),
            "SET" => "-READONLY You can't write against a read only replica.\r\n".to_owned(),
            _ => bulk("old value"),
        }
    }

    /// The same with Redis 6.2, whose error for a script that writes is one
    /// of the script's own.
    fn as_a_replica_of_redis_6(name: &str) -> String {
        match name {
            "SET" => "-ERR Error running script (call to f_8a36): @user_script:1: \
                      @user_script: 1: -READONLY You can't write against a read only replica.\r\n"
                .to_owned(),
            _ => as_a_replica(name),
        }
    }

    /// The same without its primary, where it is set to serve no old data.
    fn as_a_replica_without_its_primary(name: &str) -> String {
        match name {
            "INFO" => as_a_replica(name),
            _ => "-MASTERDOWN Link with MASTER is down and replica-serve-stale-data is set to \
                  'no'.\r\n"
                .to_owned(),
        }
    }

    /// The same while it loads the data of the server that took over, which
    /// it may have to copy whole.
    fn as_a_replica_that_loads_its_primarys_data(name: &str) -> String {
        match name {
            "INFO" => as_a_replica(name),
            _ => "-LOADING Redis is loading the dataset in memory\r\n".to_owned(),
        }
    }

    /// Once another server has taken over, the one that a cache is connected
    /// to may live on as its replica. A write that it refuses is sent again
    /// on a new connection, which goes to the new primary and serves every
    /// command from then on. Nothing fails, so nothing pauses or is logged.
    #[tokio::test]
    async fn a_write_that_a_replica_refuses_is_sent_to_the_server_that_took_over() {
        for replica in [
            as_a_replica,
            as_a_replica_of_redis_6,
            as_a_replica_without_its_primary,
            as_a_replica_that_loads_its_primarys_data,
        ] {
            let server = FakeServer::taken_over(replica, as_a_primary);
            let cache = server.cache();
            let warnings = Warnings::default();

            async {
                cache.set(KEY, b"1", MINUTE).await.expect("set, once more");
                let value = cache.get(KEY).await.expect("read, at once");
                assert_eq!(value.as_deref(), Some(b"value".as_slice()));
            }
            .with_subscriber(warnings.subscriber())
            .await;

            assert_eq!((server.sent(), server.connections()), (3, 2));
            assert_eq!(warnings.logged(), Vec::<Fields>::new());
        }
    }

    /// What a replica holds may be older than what the server that took over
    /// does, so it is not returned as what a run of the primary answered:
    /// the question goes to the new primary, by a command and by a check.
    #[tokio::test]
    async fn what_a_replica_holds_is_asked_again_of_the_server_that_took_over() {
        let expected = ("value".to_owned(), RUN.to_owned());
        for replica in [
            as_a_replica,
            as_a_replica_without_its_primary,
            as_a_replica_that_loads_its_primarys_data,
        ] {
            let server = FakeServer::taken_over(replica, as_a_primary);
            let answered = server.cache().command_with_run_id(get(KEY)).await;
            assert_eq!(answered.expect("the new primary answers"), expected);
            assert_eq!((server.sent(), server.connections()), (6, 2));

            let server = FakeServer::taken_over(replica, as_a_primary);
            let checked = server.cache().check_with_run_id(get(KEY)).await;
            assert_eq!(checked, Ok(expected.clone()));
            assert_eq!((server.sent(), server.connections()), (6, 2));
        }
    }

    /// Behind a proxy, a connection may move on to the server that took over
    /// between two commands of one request. What the other holds is not
    /// returned on the word of the one that took over, either.
    #[tokio::test]
    async fn what_a_replica_answered_before_a_proxy_moved_on_is_asked_again() {
        let expected = ("value".to_owned(), RUN.to_owned());
        for commands in 1..=3 {
            let server = FakeServer::taken_over_after(commands, as_a_replica, as_a_primary);
            let answered = server.cache().command_with_run_id(get(KEY)).await;
            assert_eq!(answered.expect("the new primary answers"), expected);

            let server = FakeServer::taken_over_after(commands, as_a_replica, as_a_primary);
            let checked = server.cache().check_with_run_id(get(KEY)).await;
            assert_eq!(checked, Ok(expected.clone()));
        }
    }

    /// Where the other was the primary until then, what it holds may be
    /// returned, but never with its own run: an adapter that knows which run
    /// it wrote to can tell that another answers now.
    #[tokio::test]
    async fn the_run_named_is_never_one_from_before_a_proxy_moved_on() {
        for commands in 1..=2 {
            let server =
                FakeServer::taken_over_after(commands, as_the_primary_before, as_a_primary);

            let answered = server
                .cache()
                .command_with_run_id::<String>(get(KEY))
                .await
                .expect("each answers");

            assert_eq!(answered.1, RUN, "after {commands} commands");
        }
    }

    /// Of the commands that a replica answers at once, the first connects
    /// again, and the others use its connection.
    #[tokio::test]
    async fn the_commands_that_a_replica_answers_at_once_share_one_new_connection() {
        let server = FakeServer::taken_over(as_a_replica, as_a_primary);
        let cache = server.cache();

        let writes = (0..8).map(|_| {
            let cache = cache.clone();
            tokio::spawn(async move { cache.set(KEY, b"1", MINUTE).await })
        });
        for write in writes.collect::<Vec<_>>() {
            write.await.expect("no panic").expect("set, once more");
        }

        assert_eq!(server.connections(), 2);
    }

    /// While the URL names a replica, a new connection finds one again: no
    /// answer, which pauses the cache, so it does not connect at each
    /// command. It tries again after the pause.
    #[tokio::test]
    async fn a_url_that_names_a_replica_gets_no_answer_and_pauses() {
        let server = FakeServer::answering(as_a_replica);
        let cache = server.cache();

        let first = cache.set(KEY, b"1", MINUTE).await;
        let second = cache.set(KEY, b"1", MINUTE).await;
        assert_eq!((server.sent(), server.connections()), (2, 2));
        let first = format!("{:?}", first.expect_err("a replica"));
        assert!(
            first.contains("failed") && first.contains("ReadOnly"),
            "{first}"
        );
        let second = format!("{:?}", second.expect_err("paused"));
        assert!(second.contains("is paused"), "{second}");

        let checked = cache.check_with_run_id::<String>(get(KEY)).await;
        assert!(
            matches!(&checked, Err(Unchecked::NoAnswer { error, .. }) if error.contains("replica")),
            "{checked:?}"
        );
        let connections = server.connections();
        assert!(a_pause_later(&cache).set(KEY, b"1", MINUTE).await.is_err());
        assert!(server.connections() > connections, "the probe tries again");
    }

    /// For an adapter that has an answer of its own when the server refuses
    /// a command, but not when none comes.
    #[tokio::test]
    async fn a_command_that_may_be_refused_tells_a_refusal_from_no_answer() {
        let value = |answer: Result<String, AppError>| answer.ok();
        let refusing = FakeServer::refusing().cache();
        let warnings = Warnings::default();
        let refused = refusing
            .command_then(get(KEY), value)
            .with_subscriber(warnings.subscriber())
            .await;
        assert_eq!(refused.expect("the server answered"), None);
        assert_eq!(warnings.logged().len(), 1, "logged, as any refusal is");

        let answering = FakeServer::answering(as_a_primary).cache();
        let answered = answering.command_then(get(KEY), value).await;
        assert_eq!(answered.expect("answered").as_deref(), Some("value"));

        let loading = FakeServer::answering(|_| {
            "-LOADING Redis is loading the dataset in memory\r\n".to_owned()
        })
        .cache();
        for _ in 0..2 {
            let silent = loading.command_then(get(KEY), value).await;
            assert!(silent.is_err(), "no answer, then paused");
        }
    }

    // The tests are in a module named after the integration whose service
    // they need, which CI selects them by (xtask/src/integrations.rs).
    mod redis {
        use uuid::Uuid;

        use super::*;

        /// The Valkey of `docker-compose.yml`, read and written on one
        /// connection.
        fn valkey() -> RedisCache {
            on(patient_redis_connection("redis://localhost:6379"))
        }

        /// The run that answers a command is the one that `INFO` names, the
        /// same for as long as the server runs, over either version of the
        /// protocol: the third answers `INFO` with a string of its own kind.
        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        async fn a_command_is_answered_with_the_run_id_of_the_server() {
            let key = format!("test:run:{}", Uuid::now_v7());
            // `::redis`, the crate: inside this module, `redis` is the module.
            let mut info = ::redis::cmd("INFO");
            info.arg("server");
            let info: String = valkey().command(info).await.expect("ask");
            let run = run_id(&info).expect("it names its run");
            assert_eq!(run.len(), 40, "{run}");
            valkey().set(&key, b"value", MINUTE).await.expect("set");

            for url in [
                "redis://localhost:6379",
                "redis://localhost:6379?protocol=resp3",
            ] {
                let cache = on(patient_redis_connection(url));
                let expected = ("value".to_owned(), run.clone());

                let answered = cache.command_with_run_id::<String>(get(&key)).await;
                let checked = cache.check_with_run_id::<String>(get(&key)).await;

                assert_eq!(answered.expect("answered"), expected, "{url}");
                assert_eq!(checked, Ok(expected), "{url}");
            }
        }

        /// A command that the server refuses, as it refuses one that an ACL
        /// does not allow, fails alone: the server answered, so the next
        /// command is sent, and answered, at once.
        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        async fn a_command_that_the_server_refuses_fails_alone_and_the_next_is_answered_at_once() {
            let cache = valkey();
            let key = format!("test:refused:{}", Uuid::now_v7());

            // `::redis`, the crate: inside this module, `redis` is the module.
            let refused = cache
                .command::<()>(::redis::cmd("BENTO-NO-SUCH-COMMAND"))
                .await;
            let next = cache.get(&key).await;

            let refused = format!("{:?}", refused.expect_err("the server refuses it"));
            assert!(refused.contains("unknown command"), "{refused}");
            assert_eq!(next.expect("the server answers at once"), None);
        }

        /// A connection that the server closed while nothing used it, as it
        /// closes each when it restarts, and may close an idle one, fails no
        /// command: the next one is sent again, on a new connection.
        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        async fn a_connection_closed_while_nothing_used_it_fails_no_command() {
            let cache = valkey();
            let mut id = ::redis::cmd("CLIENT");
            id.arg("ID");
            let first: i64 = cache.command(id.clone()).await.expect("an answer");
            let mut kill = ::redis::cmd("CLIENT");
            kill.arg("KILL").arg("ID").arg(first);
            let killed: i64 = valkey().command(kill).await.expect("an answer");
            assert_eq!(killed, 1);
            tokio::time::sleep(Duration::from_millis(50)).await;

            let next = cache.command::<i64>(id).await;

            assert_ne!(next.expect("an answer, on a new connection"), first);
            assert_eq!(cache.breaker.admit(cache.now()), Admission::Run, "no pause");
        }

        /// The probe of an outage, refused, ends it, as a value does, and is
        /// sent once: the server answered, and would refuse it again, after
        /// running again what a script did before it failed.
        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        async fn a_refused_probe_ends_the_outage_and_is_sent_once() {
            // A pause of 20 ms, so that the probe comes soon.
            let cache = RedisCache {
                breaker: Arc::new(Breaker::new(Duration::from_millis(20))),
                ..valkey()
            };
            let key = format!("test:refused:{}", Uuid::now_v7());
            assert!(cache.breaker.failed(cache.now()), "an outage starts");
            tokio::time::sleep(Duration::from_millis(30)).await;

            // Counts once, for a minute, then fails.
            let mut probe = ::redis::cmd("EVAL");
            probe
                .arg(
                    "redis.call('INCR', KEYS[1]) redis.call('PEXPIRE', KEYS[1], 60000) \
                     return redis.error_reply('ERR refused after counting')",
                )
                .arg(1)
                .arg(&key);
            let refused = cache.command::<()>(probe).await;
            let mut get = ::redis::cmd("GET");
            get.arg(&key);
            let count: Result<Option<i64>, _> = cache.command(get).await;

            let refused = format!("{:?}", refused.expect_err("the server refuses it"));
            assert!(refused.contains("refused after counting"), "{refused}");
            assert_eq!(
                count.expect("the outage has ended: the next command is sent"),
                Some(1),
                "the probe was sent once"
            );
        }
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

    /// One tenant's order count is not another's, nor the deployment's, and an
    /// adapter that asks for nobody known finds nothing.
    #[tokio::test]
    async fn what_a_module_remembers_is_found_by_the_tenant_it_is_of_alone() {
        let shared: Arc<dyn Cache> = Arc::new(MemoryCache::default());
        let orders = PerTenant::new(shared.clone());
        let (acme, globex) = (TenantId::generate(), TenantId::generate());
        let set = |value: &'static [u8]| orders.set("count", value, MINUTE);
        working_for(acme, set(b"12")).await.unwrap();
        working_for(None, set(b"3")).await.unwrap();

        // There is none to take away.
        working_for(globex, orders.delete("count")).await.unwrap();
        let found = async |whom: Whom| working_for(whom, orders.get("count")).await.unwrap();

        assert_eq!(found(acme.into()).await, Some(b"12".to_vec()));
        assert_eq!(found(Whom::Deployment).await, Some(b"3".to_vec()));
        assert_eq!(found(globex.into()).await, None);
        let own = format!("{}/count", Uuid::nil());
        assert_eq!(shared.get(&own).await.unwrap(), Some(b"3".to_vec()));
        for refused in [
            orders.get("count").await.map(drop),
            set(b"0").await,
            orders.delete("count").await,
        ] {
            let why = format!("{:?}", refused.expect_err("nobody said whose"));
            assert!(why.contains("nobody said whom"), "{why}");
        }
    }
}
