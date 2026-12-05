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
use chrono::TimeDelta;
use identity_domain::{RevokedTokens, SessionId};
use kernel::AppError;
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
    fn key(self) -> String {
        match self {
            Self::Session(id) => format!("identity:revoked:session:{id}"),
            Self::Principal(id) => format!("identity:revoked:principal:{id}"),
        }
    }
}

/// A time to live in whole milliseconds, at least one.
fn millis(ttl: TimeDelta) -> u64 {
    u64::try_from(ttl.num_milliseconds()).unwrap_or(0).max(1)
}

/// [`RevokedTokens`] in this process's memory, for tests and for a server
/// that runs as one instance. Each instance has its own list, empty after
/// a restart: with more than one, a token revoked through one keeps
/// working on the others until it expires.
///
/// An entry is forgotten once its time to live has passed, never before,
/// however many there are.
#[derive(Debug, Clone, Default)]
pub struct InMemoryRevokedTokens {
    entries: Arc<Mutex<HashMap<Entry, Instant>>>,
}

impl InMemoryRevokedTokens {
    fn add(&self, entries: impl IntoIterator<Item = Entry>, ttl: TimeDelta) {
        let now = Instant::now();
        let until = now + Duration::from_millis(millis(ttl));
        let mut kept = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|_, until| *until > now);
        kept.extend(entries.into_iter().map(|entry| (entry, until)));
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
    ) -> Result<bool, AppError> {
        let now = Instant::now();
        let kept = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let listed = |entry| kept.get(&entry).is_some_and(|until| *until > now);
        Ok(listed(Entry::Principal(principal))
            || session.is_some_and(|s| listed(Entry::session(s))))
    }
}

/// [`RevokedTokens`] in Redis, or a service that speaks its protocol, which
/// every instance of the server shares: one key per entry,
/// `identity:revoked:session:<id>` or `identity:revoked:principal:<id>`,
/// which expires with it.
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
}

impl RedisRevokedTokens {
    /// `server` must be built on the writer alone, as
    /// `platform::resources::ModuleResources::cache_server` is.
    pub fn new(server: RedisCache) -> Self {
        Self { server }
    }

    async fn add(&self, entry: Entry, ttl: TimeDelta) -> Result<(), AppError> {
        let mut command = redis::cmd("SET");
        command.arg(entry.key()).arg(1).arg("PX").arg(millis(ttl));
        self.server.command::<()>(command).await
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
    ) -> Result<bool, AppError> {
        let mut command = redis::cmd("EXISTS");
        command.arg(Entry::Principal(principal).key());
        if let Some(session) = session {
            command.arg(Entry::session(session).key());
        }
        let listed: u64 = self.server.command(command).await?;
        Ok(listed > 0)
    }
}
