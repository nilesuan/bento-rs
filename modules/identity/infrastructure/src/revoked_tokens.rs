//! The list of revoked access tokens ([`RevokedTokens`], ADR 0026): in
//! Redis, which every instance of the server shares
//! ([`RedisRevokedTokens`]), or in this process's memory
//! ([`InMemoryRevokedTokens`]).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use async_trait::async_trait;
use identity_domain::{RevokedTokens, SessionId};
use kernel::{AppError, TimeDelta, Timestamp};
use platform::cache::{RedisCache, Unchecked};
use uuid::Uuid;

/// What an entry refuses: the tokens of a session, or every token of a
/// principal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Entry {
    Session(Uuid),
    Principal(Uuid),
}

impl Entry {
    fn session(session: SessionId) -> Self {
        Self::Session(session.as_uuid())
    }

    /// The entry's key in Redis.
    fn key(self, prefix: &str) -> String {
        match self {
            Self::Session(id) => format!("{prefix}:session:{id}"),
            Self::Principal(id) => format!("{prefix}:principal:{id}"),
        }
    }
}

/// Whether a token issued at `issued_at` may be older than a list that
/// began in the second `began` (since the epoch). `iat` has whole seconds,
/// so a token of that very second may be older, and is refused too.
fn predates(issued_at: Timestamp, began: i64) -> bool {
    issued_at.timestamp() <= began
}

/// A time to live in whole milliseconds, at least one.
fn millis(ttl: TimeDelta) -> u64 {
    u64::try_from(ttl.num_milliseconds()).unwrap_or(0).max(1)
}

/// Lists `KEYS[1]` for `ARGV[1]` milliseconds, unless it is listed for
/// longer already: in one script, so that no other write comes between the
/// look and the write. `PTTL` returns -2 for a missing key and -1 for a
/// key without an expiry, which a finite revocation must not shorten.
const LIST_UNTIL_LATER: &str = "local remaining = redis.call('PTTL', KEYS[1]) \
     if remaining ~= -1 and remaining < tonumber(ARGV[1]) then \
     redis.call('SET', KEYS[1], 1, 'PX', ARGV[1]) \
     end \
     return 1";

/// Begins the list on the run `ARGV[1]` of its server, in the second
/// `ARGV[2]`, unless it began on that run already, and returns 1 if it did
/// or 0: in one script, so that one of the instances that find at once that
/// the list must begin again begins it. `KEYS[1]` holds the second, which
/// never goes back, so that an instance whose clock is behind lets in no
/// token that the list refused; `KEYS[2]` holds the run. It writes both keys
/// even when it changes neither, so that
/// [`RedisRevokedTokens::check_reads`] runs each of its commands.
const BEGIN_ON_RUN: &str = "local began = redis.call('GET', KEYS[1]) \
     local run = redis.call('GET', KEYS[2]) \
     local kept = tonumber(began) and run == ARGV[1] \
     if not kept and (tonumber(began) or 0) < tonumber(ARGV[2]) then \
     began = ARGV[2] \
     end \
     redis.call('SET', KEYS[1], began) \
     redis.call('SET', KEYS[2], ARGV[1]) \
     return kept and 0 or 1";

/// How long each key that [`RedisRevokedTokens::check`] lists lasts: a
/// second, in milliseconds. Its script writes them, as it writes an entry.
const CHECK_MILLIS: u64 = 1_000;

/// [`RevokedTokens`] in this process's memory, for tests and for a server
/// that runs as one instance. Each instance has its own list: with more
/// than one, a token revoked through one keeps working on the others until
/// it expires.
///
/// The list begins empty when the process starts, so it refuses every
/// token issued before ([`InMemoryRevokedTokens::starting_at`]): after a
/// restart, a token signed out before it does not work again.
///
/// An entry is refused until its time to live has passed, never less,
/// however many there are, and one listed again keeps the later of its two
/// ends. It stays in memory until the next revocation, which forgets every
/// entry whose time has passed.
#[derive(Debug, Clone)]
pub struct InMemoryRevokedTokens {
    entries: Arc<Mutex<HashMap<Entry, Instant>>>,
    /// The second the list began, since the epoch.
    began: i64,
}

/// A list that has known every revocation there has been, and refuses no
/// token for its age: for tests, whose tokens are issued after it.
impl Default for InMemoryRevokedTokens {
    fn default() -> Self {
        Self {
            entries: Arc::default(),
            began: i64::MIN,
        }
    }
}

impl InMemoryRevokedTokens {
    /// A list that begins `now`, as a server's does when it starts: it
    /// refuses every token issued before, which a process before this one
    /// may have revoked.
    pub fn starting_at(now: Timestamp) -> Self {
        Self {
            entries: Arc::default(),
            began: now.timestamp(),
        }
    }

    fn add(&self, entries: impl IntoIterator<Item = Entry>, ttl: TimeDelta) {
        let now = Instant::now();
        let until = now + Duration::from_millis(millis(ttl));
        let mut kept = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|_, until| *until > now);
        for entry in entries {
            // The later end: never shorten what another revocation needed.
            let kept_until = kept.entry(entry).or_insert(until);
            *kept_until = (*kept_until).max(until);
        }
    }
}

#[async_trait]
impl RevokedTokens for InMemoryRevokedTokens {
    async fn revoke_sessions(
        &self,
        sessions: &[SessionId],
        ttl: TimeDelta,
    ) -> Result<(), AppError> {
        self.add(sessions.iter().copied().map(Entry::session), ttl);
        Ok(())
    }

    async fn revoke_principal(&self, principal: Uuid, ttl: TimeDelta) -> Result<(), AppError> {
        self.add([Entry::Principal(principal)], ttl);
        Ok(())
    }

    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        let now = Instant::now();
        let kept = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let listed = |entry| kept.get(&entry).is_some_and(|until| *until > now);
        Ok(predates(issued_at, self.began)
            || listed(Entry::Principal(principal))
            || session.is_some_and(|s| listed(Entry::session(s))))
    }
}

/// [`RevokedTokens`] in Redis, or a service that speaks its protocol, which
/// every instance of the server shares: one key per entry,
/// `identity:revoked:session:<id>` or `identity:revoked:principal:<id>`,
/// which expires with it. A key listed again keeps the later of its two
/// ends: a short Lua script, `LIST_UNTIL_LATER`, compares them on the
/// server.
///
/// The list is complete only since it began, and only on the run of the
/// server that it began on (ADR 0099). Two keys that never expire say so:
/// `identity:revoked:began`, the second it began, and
/// `identity:revoked:run_id`, the `run_id` that the server drew as its
/// process started. One round trip reads them with a token's entries, and
/// asks the server which run of it answers. Where they do not name that
/// run, entries may be missing: a server that restarted has loaded a
/// snapshot from before its last writes, or nothing, and a replica that
/// took over, or a server restored from a backup, may lack them too. The
/// list then begins again, on the run that answers, and every token issued
/// before is refused once, rather than a revoked one let back in. Entries
/// lost while the server runs, as when it evicts keys, or is made to load
/// older data without a restart, do not show: an operator who fears that
/// deletes `began`, and the list begins again (runbook, RB-07).
///
/// The server must allow what this runs. To list an entry: `EVAL`, and
/// `PTTL` and `SET` on both kinds of key. To read the list, which nothing
/// does behind an identity provider: `INFO`, which must name a `run_id`,
/// `MGET` on every key, and `EVAL`, `GET` and `SET` on the two above, to
/// begin it. As `serve` and `work` start, `server` tries them, and stops
/// where one is refused ([`RedisRevokedTokens::check`] and
/// [`RedisRevokedTokens::check_reads`]).
///
/// It runs its commands through a [`RedisCache`] built on the server's
/// writer, never a replica, which could miss a revocation made a moment
/// before: within its timeout, and failing at once while it pauses after a
/// failure. Then every request that carries a token fails too, rather than
/// let a revoked token in.
///
/// An entry must outlive the tokens it refuses, so the server must not
/// evict keys when it runs out of memory: `maxmemory-policy noeviction`.
/// `server` warns as `serve` and `work` start when
/// [`RedisCache::eviction_policy`] says otherwise, and when it cannot
/// tell, as on ElastiCache and MemoryDB, which refuse `CONFIG`.
#[derive(Debug, Clone)]
pub struct RedisRevokedTokens {
    server: RedisCache,
    prefix: String,
}

impl RedisRevokedTokens {
    /// `server` must be built on the writer alone, as
    /// `platform::resources::ModuleResources::cache_server` is.
    pub fn new(server: RedisCache) -> Self {
        Self::with_prefix(server, "identity:revoked")
    }

    /// The same, with keys that start with `prefix`: a list of its own on
    /// a server that another one uses, such as each test's.
    pub fn with_prefix(server: RedisCache, prefix: impl Into<String>) -> Self {
        Self {
            server,
            prefix: prefix.into(),
        }
    }

    /// Runs the script that lists an entry on one key of each kind that
    /// the list writes, `<prefix>:session:<id>` and
    /// `<prefix>:principal:<id>`, `identity:revoked:…` in `server`: each
    /// for a fresh id that no token carries, and for a second, outside the
    /// pause after failures. `serve` and `work` call it as they start, so
    /// that a server that refuses `EVAL`, a command that the script runs,
    /// or either kind of key, as an ACL may, stops them there, rather than
    /// fails each sign-out, revocation and deletion later. It stops at the
    /// first refusal. A server that does not answer is no refusal. It
    /// writes no other key, and runs none of the commands that read the
    /// list, which [`check_reads`](Self::check_reads) runs.
    pub async fn check(&self) -> Result<(), Unchecked> {
        for entry in [
            Entry::Session(Uuid::now_v7()),
            Entry::Principal(Uuid::now_v7()),
        ] {
            self.server
                .check::<()>(self.list_until_later(entry, CHECK_MILLIS))
                .await?;
        }
        Ok(())
    }

    /// Reads the list as for a token, with fresh ids that no token carries,
    /// then runs the script that begins it, on the list's own two keys and
    /// for the run that answered: all outside the pause after failures. So
    /// a list that began on another run begins again here, rather than at
    /// the next token. `serve` and `work` call it as they start, unless an
    /// identity provider keeps the accounts, so that a server that refuses
    /// `INFO`, `MGET`, `EVAL`, a command that the script runs or one of the
    /// keys, as an ACL or cluster mode may, or whose `INFO` names no
    /// `run_id`, stops them there, rather than fails each request with a
    /// token, at once or when the list next begins. A server that does not
    /// answer is no refusal.
    pub async fn check_reads(&self) -> Result<(), Unchecked> {
        let entries = [
            Entry::Principal(Uuid::now_v7()),
            Entry::Session(Uuid::now_v7()),
        ];
        let (_, run_id) = self
            .server
            .check_with_run_id::<Vec<Option<String>>>(self.read(&entries))
            .await?;
        if self.server.check(self.begin_on_run(&run_id)).await? {
            warn_that_it_begins();
        }
        Ok(())
    }

    fn began_key(&self) -> String {
        format!("{}:began", self.prefix)
    }

    fn run_id_key(&self) -> String {
        format!("{}:run_id", self.prefix)
    }

    /// The command that lists `entry` for `millis` milliseconds, unless it
    /// is listed until later: the same for an entry and for the check.
    fn list_until_later(&self, entry: Entry, millis: u64) -> redis::Cmd {
        let mut command = redis::cmd("EVAL");
        command
            .arg(LIST_UNTIL_LATER)
            .arg(1)
            .arg(entry.key(&self.prefix))
            .arg(millis);
        command
    }

    async fn add(&self, entry: Entry, ttl: TimeDelta) -> Result<(), AppError> {
        self.server
            .command::<()>(self.list_until_later(entry, millis(ttl)))
            .await
    }

    /// The command that begins the list now on the run `run_id` of its
    /// server, unless it began there already, and says whether it did: the
    /// same for a token and for the check.
    fn begin_on_run(&self, run_id: &str) -> redis::Cmd {
        let mut command = redis::cmd("EVAL");
        command
            .arg(BEGIN_ON_RUN)
            .arg(2)
            .arg(self.began_key())
            .arg(self.run_id_key())
            .arg(run_id)
            .arg(Timestamp::now().timestamp());
        command
    }

    /// The command that reads when the list began, on which run of its
    /// server, and `entries`, in that order: the same for a token and for
    /// the check.
    fn read(&self, entries: &[Entry]) -> redis::Cmd {
        let mut command = redis::cmd("MGET");
        command.arg(self.began_key()).arg(self.run_id_key());
        for entry in entries {
            command.arg(entry.key(&self.prefix));
        }
        command
    }

    /// Reads the list, and which run of its server answers, in one round
    /// trip.
    async fn reading(&self, entries: &[Entry]) -> Result<Reading, AppError> {
        let (values, run_id): (Vec<Option<String>>, _) =
            self.server.command_with_run_id(self.read(entries)).await?;
        let [began, began_on, listed @ ..] = values.as_slice() else {
            return Err(AppError::internal("MGET answered too few values"));
        };
        let began = match (began, began_on) {
            (Some(began), Some(began_on)) if *began_on == run_id => began.parse().ok(),
            _ => None,
        };
        Ok(Reading {
            began,
            listed: listed.iter().any(Option::is_some),
            run_id,
        })
    }
}

/// What one round trip reads of the list in Redis.
struct Reading {
    /// The second the list began on the run that answered; `None` when it
    /// did not begin there, and may miss entries.
    began: Option<i64>,
    /// Whether one of the entries asked for is on the list.
    listed: bool,
    /// The run of the server that answered.
    run_id: String,
}

fn warn_that_it_begins() {
    tracing::warn!(
        "the list of revoked access tokens begins again: it is new, or its server restarted, \
         was replaced or lost its data; every access token issued before now is refused, and \
         its client must refresh"
    );
}

#[async_trait]
impl RevokedTokens for RedisRevokedTokens {
    async fn revoke_sessions(
        &self,
        sessions: &[SessionId],
        ttl: TimeDelta,
    ) -> Result<(), AppError> {
        // One at a time: a user has a handful of sessions, and a command
        // that fails stops the rest, so the caller can try them all again.
        for session in sessions {
            self.add(Entry::session(*session), ttl).await?;
        }
        Ok(())
    }

    async fn revoke_principal(&self, principal: Uuid, ttl: TimeDelta) -> Result<(), AppError> {
        self.add(Entry::Principal(principal), ttl).await
    }

    async fn is_revoked(
        &self,
        principal: Uuid,
        session: Option<SessionId>,
        issued_at: Timestamp,
    ) -> Result<bool, AppError> {
        let entries: Vec<Entry> = [Entry::Principal(principal)]
            .into_iter()
            .chain(session.map(Entry::session))
            .collect();
        let mut list = self.reading(&entries).await?;
        if list.began.is_none() {
            let begun = self.server.command(self.begin_on_run(&list.run_id));
            if begun.await? {
                warn_that_it_begins();
            }
            // Read again, rather than trusted: only a reading says that the
            // list began on the run that answers.
            list = self.reading(&entries).await?;
        }
        let Some(began) = list.began else {
            return Err(AppError::internal(
                "the list of revoked tokens did not begin on the server that answers",
            ));
        };
        Ok(predates(issued_at, began) || list.listed)
    }
}
