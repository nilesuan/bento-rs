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
use platform::cache::RedisCache;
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
/// however many there are. It stays in memory until the next revocation,
/// which forgets every entry whose time has passed.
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
            let expiry = kept.entry(entry).or_insert(until);
            *expiry = match entry {
                Entry::Principal(_) => (*expiry).max(until),
                Entry::Session(_) => until,
            };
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
/// which expires with it.
///
/// `identity:revoked:began`, which never expires, holds the second the list
/// began. When it is missing, the server is new or lost its data, and its
/// entries with it: a restart without persistence, a failover to a replica
/// that lagged, a restore from a backup, a flush. The next check writes it
/// again, and every token issued before is refused once, rather than a
/// revoked one let back in. An operator who fears that entries were lost
/// deletes the key (runbook, RB-07).
///
/// It runs its commands through a [`RedisCache`] built on the server's
/// writer, never a replica, which could miss a revocation made a moment
/// before: within its timeout, and failing at once while it pauses after a
/// failure. Then every request that carries a token fails too, rather than
/// let a revoked token in.
///
/// An entry must outlive the tokens it refuses, so the server must not
/// evict keys when it runs out of memory: `maxmemory-policy noeviction`.
/// `server` warns at startup when [`RedisCache::eviction_policy`] says
/// otherwise.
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

    fn began_key(&self) -> String {
        format!("{}:began", self.prefix)
    }

    async fn add(&self, entry: Entry, ttl: TimeDelta) -> Result<(), AppError> {
        let key = entry.key(&self.prefix);
        let ttl = millis(ttl);
        let command = match entry {
            Entry::Principal(_) => {
                // Compare and write atomically, even when several instances
                // revoke the same principal. PTTL returns -1 for a key with
                // no expiry, and -2 for a key that is absent.
                let mut command = redis::cmd("EVAL");
                command
                    .arg(
                        "local remaining = redis.call('PTTL', KEYS[1])\n\
                         if remaining ~= -1 and remaining < tonumber(ARGV[1]) then\n\
                           return redis.call('SET', KEYS[1], 1, 'PX', ARGV[1])\n\
                         end",
                    )
                    .arg(1)
                    .arg(key)
                    .arg(ttl);
                command
            }
            Entry::Session(_) => {
                let mut command = redis::cmd("SET");
                command.arg(key).arg(1).arg("PX").arg(ttl);
                command
            }
        };
        self.server.command::<()>(command).await
    }

    /// Begins the list now, unless another instance just did, and returns
    /// the second it began.
    async fn begin(&self) -> Result<i64, AppError> {
        let mut set = redis::cmd("SET");
        set.arg(self.began_key())
            .arg(Timestamp::now().timestamp())
            .arg("NX");
        let written: Option<String> = self.server.command(set).await?;
        if written.is_some() {
            tracing::warn!(
                "the list of revoked access tokens is new, or its server lost its data: \
                 every access token issued before now is refused, and its client must refresh"
            );
        }
        let mut get = redis::cmd("GET");
        get.arg(self.began_key());
        let began: Option<i64> = self.server.command(get).await?;
        began.ok_or_else(|| AppError::internal("the list of revoked tokens lost its start"))
    }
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
        // One command: when the list began, and the token's entries.
        let mut command = redis::cmd("MGET");
        command
            .arg(self.began_key())
            .arg(Entry::Principal(principal).key(&self.prefix));
        if let Some(session) = session {
            command.arg(Entry::session(session).key(&self.prefix));
        }
        let values: Vec<Option<i64>> = self.server.command(command).await?;
        let Some((began, entries)) = values.split_first() else {
            return Err(AppError::internal("MGET answered no value"));
        };
        let began = match began {
            Some(began) => *began,
            None => self.begin().await?,
        };
        Ok(predates(issued_at, began) || entries.iter().any(Option::is_some))
    }
}
