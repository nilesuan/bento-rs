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
/// server, so the server must allow `EVAL`, and the `PTTL` and `SET` that
/// the script runs, on both kinds of key. As `serve` and `work` start,
/// `server` runs the script once on a key of each kind, and stops them
/// when the server refuses it on either ([`RedisRevokedTokens::check`]).
/// That check covers only the script on those two kinds of key: not the
/// `MGET` that reads the list, nor the `GET` and `SET` of `began`, below,
/// which the list ran before it had a script.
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
    /// list.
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

    fn began_key(&self) -> String {
        format!("{}:began", self.prefix)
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

#[cfg(test)]
mod tests {
    use identity_domain::jobs::{
        LIST_REVOKED_TOKENS, LISTING_BUDGET, SESSIONS_PER_JOB, SESSIONS_PER_LISTING,
    };

    use super::*;

    #[test]
    fn the_sessions_a_flow_lists_at_a_time_fit_in_its_budget_even_at_the_commands_timeout() {
        // One command for each session, each of which may take the cache's
        // timeout on a server that is slow but answers. A flow lists this
        // many at a time, and starts no more once its budget is spent: so
        // it lists the first ones whatever the pace, and passes its budget
        // by this much at most.
        let sessions = u32::try_from(SESSIONS_PER_LISTING).expect("a few at most");
        let slowest = RedisCache::TIMEOUT * sessions;
        let budget = LISTING_BUDGET
            .to_std()
            .expect("a budget that is not negative");

        assert!(
            slowest <= budget,
            "{SESSIONS_PER_LISTING} sessions may take {slowest:?}: more than a flow's budget, \
             {budget:?}"
        );
    }

    #[test]
    fn a_listing_job_lists_all_its_sessions_in_one_try_even_at_the_commands_timeout() {
        // One command for each session, each of which may take the cache's
        // timeout on a server that is slow but answers. A try cut off at
        // its timeout is tried again from the first session.
        let sessions = u32::try_from(SESSIONS_PER_JOB).expect("a few hundred at most");
        let slowest = RedisCache::TIMEOUT * sessions;
        let spare = Duration::from_secs(10);

        assert!(
            slowest + spare <= LIST_REVOKED_TOKENS.timeout(),
            "{SESSIONS_PER_JOB} sessions may take {slowest:?}: more than a try's {:?}, less \
             {spare:?} to spare",
            LIST_REVOKED_TOKENS.timeout()
        );
    }
}
