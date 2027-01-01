//! The list of revoked access tokens ([`RevokedTokens`], ADR 0026): in
//! Redis ([`RedisRevokedTokens`]) or in Postgres ([`PgRevokedTokens`]),
//! either of which every instance of the server shares, or in this process's
//! memory ([`InMemoryRevokedTokens`]).

mod postgres;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicI64, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use identity_domain::{RevokedTokens, SessionId};
use kernel::{AppError, TimeDelta, Timestamp};
use platform::cache::{RedisCache, Unchecked};
use uuid::Uuid;

pub use postgres::PgRevokedTokens;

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

/// The longest that [`until_over`] waits, in milliseconds: the second that a
/// list began in, and four more, by which the clocks of two instances may
/// be apart.
const LONGEST_WAIT: u64 = 5_000;

/// Waits for the second `began` (since the epoch) to end on this instance's
/// clock, which dates the tokens that it issues: a list that began in it
/// refuses the tokens issued until then, and none issued from then on.
/// Another instance may have begun the list, by a clock a little ahead of
/// this one's. A second that is more than [`LONGEST_WAIT`] off is not waited
/// for: one of the two clocks is wrong, and no request should last until
/// this one catches up. Returns whether the second has ended.
async fn until_over(began: i64) -> bool {
    let over = began.saturating_add(1).saturating_mul(1_000);
    let left = over.saturating_sub(Timestamp::now().timestamp_millis());
    let left = u64::try_from(left).unwrap_or(0);
    if (1..=LONGEST_WAIT).contains(&left) {
        tokio::time::sleep(Duration::from_millis(left)).await;
    }
    left <= LONGEST_WAIT
}

/// Waits until a token that this instance issues is not refused for its age
/// by a list that began in the second `began` ([`until_over`]), and fails
/// where that is too far off. Every client of this instance is then refused
/// however often it refreshes, by answers that look like any other `401`, so
/// this logs why: once for each `began`, as `logged` holds the last that it
/// did for.
async fn until_a_token_holds(began: i64, logged: &AtomicI64) -> Result<(), AppError> {
    if until_over(began).await {
        return Ok(());
    }
    if logged.swap(began, Ordering::Relaxed) != began {
        tracing::error!(
            ahead_secs = began.saturating_sub(Timestamp::now().timestamp()),
            "the list of revoked access tokens began later than this instance's clock has it: \
             every access token that this instance issues is refused until its clock gets there; \
             the clock of this instance, or of the one that began the list, is wrong"
        );
    }
    Err(AppError::internal(
        "the list of revoked tokens began too far ahead of this instance's clock",
    ))
}

/// Whether a list that began in the second `began` refuses a token issued
/// at `issued_at` for its age. It says so only once that second is over: the
/// token's client refreshes at once, through another instance perhaps, whose
/// list began before ([`Unwritten`]). A token issued there in this second
/// would be refused here too, and many clients take a second refusal in a
/// row for the end of the session.
async fn refuses_for_its_age(issued_at: Timestamp, began: i64) -> bool {
    let refused = predates(issued_at, began);
    if refused {
        until_over(began).await;
    }
    refused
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
/// `ARGV[2]`, unless it began on that run already, and returns 1 if this
/// began it, or 0: in one script, so that one of the instances that find at
/// once that the list must begin again begins it.
/// `KEYS[1]` holds the second, which never goes back, so that an instance
/// whose clock is behind lets in no token that the list refused; `KEYS[2]`
/// holds the run. It writes both keys even when it changes neither, so that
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

/// [`RevokedTokens`] in this process's memory, for tests, and for a server
/// whose accounts an identity provider keeps, where nothing asks whether a
/// token is revoked. Each instance has its own list: with more than one, a
/// token revoked through one would keep working on the others until it
/// expires.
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
    /// See [`until_a_token_holds`]: the clock may be set back once the list
    /// has begun.
    logged_ahead: Arc<AtomicI64>,
}

/// A list that has known every revocation there has been, and refuses no
/// token for its age: for tests, whose tokens are issued after it.
impl Default for InMemoryRevokedTokens {
    fn default() -> Self {
        Self {
            entries: Arc::default(),
            began: i64::MIN,
            logged_ahead: Arc::default(),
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
            logged_ahead: Arc::default(),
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
    async fn begin(&self) -> Result<(), AppError> {
        until_a_token_holds(self.began, &self.logged_ahead).await
    }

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
        let listed = {
            let now = Instant::now();
            let kept = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let listed = |entry| kept.get(&entry).is_some_and(|until| *until > now);
            listed(Entry::Principal(principal))
                || session.is_some_and(|session| listed(Entry::session(session)))
        };
        Ok(listed || refuses_for_its_age(issued_at, self.began).await)
    }

    async fn delete_expired(&self, _limit: u32) -> Result<u64, AppError> {
        Ok(0)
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
/// list then begins again, on the run that answers, and is read again: every
/// token issued before is refused once, rather than a revoked one let back
/// in. That happens at the check of a token, or before one is issued
/// ([`begin`](RevokedTokens::begin)), whichever comes first. Entries lost
/// while the server runs, as when it evicts keys, or is made to load older
/// data without a restart, do not show: an operator who fears that deletes
/// `began`, and the list begins again (runbook, RB-07).
///
/// A server that has just taken over may refuse every write, as while it has
/// too few replicas (`NOREPLICAS`) or no memory left (`OOM`). Each instance
/// then keeps in its memory the second it began the list in, until the
/// server lets one of them write its own there ([`Unwritten`]). The tokens
/// issued since work meanwhile, and what would list one fails. On one that
/// does not say when the list began before, since it is new or was emptied,
/// every check of a token fails until it writes.
///
/// The server must allow what this runs. To list an entry: `EVAL`, and
/// `PTTL` and `SET` on both kinds of key. To read the list, which nothing
/// does behind an identity provider: `INFO`, which must name a `run_id`,
/// `MGET` on every key, and `EVAL`, `GET` and `SET` on the two above, to
/// begin it. As `serve` and `work` start, `framework` tries them, and stops
/// where one is refused ([`RedisRevokedTokens::check`] and
/// [`RedisRevokedTokens::check_reads`]).
///
/// It runs its commands through a [`RedisCache`] built on the server's
/// writer, never a replica, which could miss a revocation made a moment
/// before: within its timeout, and failing at once while it pauses after a
/// failure. Then every request that carries a token fails too, rather than
/// let a revoked token in. What it asks before a token is issued may go over
/// another, so that it causes no such pause, unless the list must begin
/// ([`with_begin_apart`](RedisRevokedTokens::with_begin_apart)).
///
/// An entry must outlive the tokens it refuses, so the server must not
/// evict keys when it runs out of memory: `maxmemory-policy noeviction`.
/// `framework` warns as `serve` and `work` start when
/// [`RedisCache::eviction_policy`] says otherwise, and when it cannot
/// tell, as on ElastiCache and MemoryDB, which refuse `CONFIG`.
#[derive(Debug, Clone)]
pub struct RedisRevokedTokens {
    server: RedisCache,
    /// The same server, for [`begin`](RevokedTokens::begin) alone: see
    /// [`with_begin_apart`](Self::with_begin_apart).
    begin_apart: RedisCache,
    prefix: String,
    unwritten: Arc<Mutex<Option<Unwritten>>>,
    /// See [`until_a_token_holds`].
    logged_ahead: Arc<AtomicI64>,
}

/// The second this instance began the list in, on a run of its server that
/// refuses to write it. It is as safe as one that every instance shares: a
/// token issued since can only have been revoked on that run, which has its
/// entry, or refused it, which failed what revoked it. It is kept while the
/// server refuses, so that a client refreshes once for each instance rather
/// than at each request, and forgotten as soon as this instance finds that
/// the list has begun on the server. All of that goes by the connection that
/// checks and revokes tokens: the one apart may lead to another server.
///
/// There is none where the server does not say when the list began: it
/// would say the same each time that it lost its data or an operator had the
/// list begin again, and what was revoked before the last of them would be
/// let in.
#[derive(Debug)]
struct Unwritten {
    /// The run, and the start that the server had, of another.
    run_id: String,
    over: Start,
    began: i64,
}

impl Unwritten {
    /// The second it is, where it is of the run that `list` was read from,
    /// and the server still has the start that it had then. One that has
    /// another was the replica of a server that the list began on meanwhile,
    /// and may lack what was listed there last.
    fn of(unwritten: Option<&Self>, list: &Reading) -> Option<i64> {
        unwritten
            .filter(|unwritten| unwritten.run_id == list.run_id && unwritten.over == list.start)
            .map(|unwritten| unwritten.began)
    }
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
            begin_apart: server.clone(),
            server,
            prefix: prefix.into(),
            unwritten: Arc::default(),
            logged_ahead: Arc::default(),
        }
    }

    /// The same list, but [`begin`](RevokedTokens::begin) asks whether it has
    /// begun over `apart`: its server again, over a connection of its own, as
    /// `platform::resources::Resources::cache_server_apart` gives. Anyone can
    /// try to sign in, as often as they like, and each try runs `begin`
    /// before it is known who they are. Commands on one connection take
    /// turns, so on the one that checks tokens a flood of tries would hold up
    /// every signed-in request, and one try without an answer in time would
    /// fail them all, for a pause (ADR 0084).
    ///
    /// Where it has not, as right after its server restarted, it begins over
    /// the connection that checks tokens and signs them out, never over
    /// `apart`. After a failover the two may lead to different servers for a
    /// while: a list that began on one of them, while tokens are signed out
    /// on the other, would let those in once they are checked there.
    #[must_use]
    pub fn with_begin_apart(self, apart: RedisCache) -> Self {
        Self {
            begin_apart: apart,
            ..self
        }
    }

    /// Runs the script that lists an entry on one key of each kind that
    /// the list writes, `<prefix>:session:<id>` and
    /// `<prefix>:principal:<id>`, `identity:revoked:…` in `framework`: each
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
    /// token, or leaves each instance to begin the list for itself. A server
    /// that does not answer, or is a replica, is no refusal.
    pub async fn check_reads(&self) -> Result<(), Unchecked> {
        let entries = [
            Entry::Principal(Uuid::now_v7()),
            Entry::Session(Uuid::now_v7()),
        ];
        let (_, run_id) = self
            .server
            .check_with_run_id::<Vec<Option<String>>>(self.read(&entries))
            .await?;
        let begin = self.begin_on_run(&run_id, Timestamp::now().timestamp());
        if self.server.check(begin).await? {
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

    /// The command that begins the list on the run `run_id` of its server,
    /// in the second `start`, unless it began there already, and says
    /// whether this began it: the same for a token and for the check.
    fn begin_on_run(&self, run_id: &str, start: i64) -> redis::Cmd {
        let mut command = redis::cmd("EVAL");
        command
            .arg(BEGIN_ON_RUN)
            .arg(2)
            .arg(self.began_key())
            .arg(self.run_id_key())
            .arg(run_id)
            .arg(start);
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

    /// Reads the list over `server`, and which run of it answers, in one
    /// round trip.
    async fn reading(&self, server: &RedisCache, entries: &[Entry]) -> Result<Reading, AppError> {
        let (values, run_id): (Vec<Option<String>>, _) =
            server.command_with_run_id(self.read(entries)).await?;
        let [began, began_on, listed @ ..] = values.as_slice() else {
            return Err(AppError::internal("MGET answered too few values"));
        };
        Ok(Reading {
            start: Start {
                began: began.as_deref().and_then(|began| began.parse().ok()),
                run_id: began_on.clone(),
            },
            listed: listed.iter().any(Option::is_some),
            run_id,
        })
    }

    /// Whether one of `entries` is listed, and the second the list began in:
    /// here and now, where it has not on the run that answers.
    ///
    /// Once it has, the list is read again, and only that counts. A proxy
    /// may move the connection to another server between two commands: the
    /// entries first read may be those of a server that is gone, while
    /// another instance began the list on the one that answers since, and
    /// listed a token there.
    async fn begun(&self, entries: &[Entry]) -> Result<(bool, i64), AppError> {
        let list = self.reading(&self.server, entries).await?;
        if let Some(began) = self.began(&list) {
            return Ok((list.listed, began));
        }
        self.begin_again(list).await?;
        let list = self.reading(&self.server, entries).await?;
        self.began(&list)
            .or_else(|| Unwritten::of(self.unwritten().as_ref(), &list))
            .map(|began| (list.listed, began))
            .ok_or_else(|| {
                AppError::internal(
                    "the list of revoked tokens was not read from the server that it began on",
                )
            })
    }

    /// The second the list began, if it has on the run that `list` was read
    /// from. This instance's own start is then forgotten.
    fn began(&self, list: &Reading) -> Option<i64> {
        let began = list.began()?;
        *self.unwritten() = None;
        Some(began)
    }

    /// Begins the list on the run that `list` was read from: for this
    /// instance alone, where the server refuses to write it but says when it
    /// began before. What follows from the server's answer is done even when
    /// the caller has left: once the list has begun, no other check says so in
    /// the log.
    async fn begin_again(&self, list: Reading) -> Result<(), AppError> {
        let kept = Unwritten::of(self.unwritten().as_ref(), &list);
        let start = kept.unwrap_or_else(|| Timestamp::now().timestamp());
        let begin = self.begin_on_run(&list.run_id, start);
        let this = self.clone();
        self.server
            .command_then(begin, move |begins| match begins {
                Ok(true) => {
                    warn_that_it_begins();
                    Ok(())
                }
                Ok(false) => Ok(()),
                Err(_) => this.begin_here(&list, start),
            })
            .await?
    }

    /// Begins the list in the second `start` for this instance alone, where
    /// the server that `list` was read from refuses to write that it begins.
    fn begin_here(&self, list: &Reading, start: i64) -> Result<(), AppError> {
        let Some(before) = list.start.began else {
            return Err(AppError::internal(
                "the list of revoked tokens has yet to begin, and its server refuses to write it",
            ));
        };
        // Of the checks that the server refuses at once, the first keeps
        // where the list began.
        let mut unwritten = self.unwritten();
        if Unwritten::of(unwritten.as_ref(), list).is_none() {
            *unwritten = Some(Unwritten {
                run_id: list.run_id.clone(),
                over: list.start.clone(),
                // Never earlier than on the run before, as the script has it.
                began: start.max(before),
            });
            warn_that_it_begins_here();
        }
        Ok(())
    }

    /// A panic while the lock was held cannot leave it half written, so a
    /// poisoned lock is still safe to use.
    fn unwritten(&self) -> MutexGuard<'_, Option<Unwritten>> {
        self.unwritten
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// What one round trip reads of the list in Redis.
struct Reading {
    start: Start,
    /// Whether one of the entries asked for is on the list.
    listed: bool,
    /// The run of the server that answered.
    run_id: String,
}

/// What the list's own two keys hold: the second it began, and the run of
/// its server that it began on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Start {
    began: Option<i64>,
    run_id: Option<String>,
}

impl Reading {
    /// The second the list began, if that was on the run that answered: if
    /// not, entries may be missing.
    fn began(&self) -> Option<i64> {
        self.start
            .began
            .filter(|_| self.start.run_id.as_ref() == Some(&self.run_id))
    }
}

/// The longest that a flow waits to hear that the list has begun: the
/// cache's timeout for each of the four commands that this takes at most.
/// Each may wait behind others before it is sent, and its timeout starts
/// only then, but the flow issues its token whatever it hears.
const LONGEST_BEGINNING: Duration = RedisCache::TIMEOUT.saturating_mul(4);

/// The longest that listing `sessions` of them takes: the cache's timeout for
/// each, and a pause at least, in which one gives up its wait too. A command
/// may wait behind others before it is sent, and its timeout starts only
/// then: without this limit, ten could wait so for a minute. A flow counts
/// on it to queue a job for the sessions it could not list before its
/// request times out, and a try of that job to end before its own time does
/// (ADR 0093).
fn longest_listing(sessions: usize) -> Duration {
    let sessions = u32::try_from(sessions).unwrap_or(u32::MAX);
    RedisCache::TIMEOUT
        .saturating_mul(sessions)
        .max(RedisCache::PAUSE)
}

fn warn_that_it_begins() {
    tracing::warn!(
        "the list of revoked access tokens begins again: it is new, or its server restarted, \
         was replaced or lost its data; every access token issued before is refused, and its \
         client must refresh"
    );
}

fn warn_that_it_begins_here() {
    tracing::warn!(
        "the list of revoked access tokens begins again for this instance alone: its server \
         restarted or was replaced, and refuses to write; every access token issued before is \
         refused, and its client must refresh, once for each instance until the server writes \
         again"
    );
}

#[async_trait]
impl RevokedTokens for RedisRevokedTokens {
    async fn begin(&self) -> Result<(), AppError> {
        let asking = async {
            let list = self.reading(&self.begin_apart, &[]).await?;
            match list.began() {
                Some(began) => Ok(began),
                None => Ok(self.begun(&[]).await?.1),
            }
        };
        let began = tokio::time::timeout(LONGEST_BEGINNING, asking)
            .await
            .unwrap_or_else(|_| {
                Err(AppError::internal(format!(
                    "the list of revoked tokens did not say within {LONGEST_BEGINNING:?} that it has begun"
                )))
            })?;
        until_a_token_holds(began, &self.logged_ahead).await
    }

    async fn revoke_sessions(
        &self,
        sessions: &[SessionId],
        ttl: TimeDelta,
    ) -> Result<(), AppError> {
        // One at a time: a user has a handful of sessions, and a command
        // that fails stops the rest, so the caller can try them all again.
        let listing = async {
            for session in sessions {
                self.add(Entry::session(*session), ttl).await?;
            }
            Ok(())
        };
        let longest = longest_listing(sessions.len());
        tokio::time::timeout(longest, listing)
            .await
            .unwrap_or_else(|_| {
                Err(AppError::internal(format!(
                    "the list of revoked tokens did not list {} sessions within {longest:?}",
                    sessions.len()
                )))
            })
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
        let (listed, began) = self.begun(&entries).await?;
        Ok(listed || refuses_for_its_age(issued_at, began).await)
    }

    async fn delete_expired(&self, _limit: u32) -> Result<u64, AppError> {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use identity_domain::jobs::{
        LIST_REVOKED_TOKENS, LISTING_BUDGET, SESSIONS_PER_JOB, SESSIONS_PER_LISTING,
    };
    use kernel::testing::TracedErrors;

    use super::*;

    /// The instance that began the list has a clock a little ahead of this
    /// one's: a token issued here from then on is not refused for its age.
    #[tokio::test]
    async fn a_second_a_little_ahead_of_this_clock_is_waited_for() {
        let began = Timestamp::now().timestamp() + 1;

        let over = until_over(began).await;

        assert!(over, "it says that the second is not over");
        assert!(!predates(Timestamp::now(), began), "issued too early");
    }

    /// A clock that is far ahead of this one's holds up no request.
    #[tokio::test]
    async fn a_second_far_ahead_of_this_clock_is_not_waited_for() {
        let asked = Instant::now();

        let over = until_over(Timestamp::now().timestamp() + 60).await;

        assert!(!over, "it says that the second is over");
        assert!(asked.elapsed() < Duration::from_secs(1), "waited for it");
    }

    /// The clock was set back by a minute after the server started: the list
    /// says that no token issued yet holds, and logs why, once.
    #[tokio::test]
    async fn a_list_in_memory_that_began_far_ahead_of_this_clock_fails_and_says_so_once() {
        let errors = TracedErrors::start();
        let list = InMemoryRevokedTokens::starting_at(Timestamp::now() + TimeDelta::minutes(1));

        let first = list.begin().await;
        let second = list.begin().await;

        assert!(first.is_err() && second.is_err(), "it promised too much");
        let [event] = &errors.events()[..] else {
            panic!("logged once: {:?}", errors.events());
        };
        assert!(event.message.contains("clock"), "{event:?}");
    }

    /// A server that refused to write when it took over from `gone`, where
    /// the list began at 1, so that this instance counts the list from 5.
    #[test]
    fn an_own_start_holds_on_its_run_while_the_servers_keys_stay_as_they_were() {
        let start = |began, run_id: &str| Start {
            began,
            run_id: Some(run_id.to_owned()),
        };
        let own = Unwritten {
            run_id: "first".to_owned(),
            over: start(Some(1), "gone"),
            began: 5,
        };
        let on = |run_id: &str, start| {
            let list = Reading {
                start,
                listed: false,
                run_id: run_id.to_owned(),
            };
            Unwritten::of(Some(&own), &list)
        };

        assert_eq!(on("first", start(Some(1), "gone")), Some(5));
        // Another replica of `gone` takes over from `first`, and may lack
        // what was listed there.
        assert_eq!(on("second", start(Some(1), "gone")), None);
        // The list began on `second`, and `first`, its replica since, takes
        // over again.
        assert_eq!(on("first", start(Some(7), "second")), None);
        // An operator has the list begin again.
        assert_eq!(on("first", start(None, "gone")), None);
    }

    #[test]
    fn one_session_has_as_long_to_wait_as_ten() {
        // A sign-out lists one. Behind a flood it waits its turn, rather
        // than fail once the cache's timeout has passed.
        for sessions in 1..=10 {
            assert_eq!(longest_listing(sessions), RedisCache::PAUSE);
        }
        assert_eq!(longest_listing(11), RedisCache::TIMEOUT * 11);
    }

    #[test]
    fn the_sessions_a_flow_lists_at_a_time_fit_in_its_budget_even_at_the_commands_timeout() {
        // One command for each session, each of which may take the cache's
        // timeout on a server that is slow but answers. A flow lists this
        // many at a time, and starts no more once its budget is spent: so
        // it lists the first ones whatever the server's pace, and passes
        // its budget by this much at most.
        let slowest = longest_listing(SESSIONS_PER_LISTING);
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
        let slowest = longest_listing(SESSIONS_PER_JOB);
        let spare = Duration::from_secs(10);

        assert!(
            slowest + spare <= LIST_REVOKED_TOKENS.timeout(),
            "{SESSIONS_PER_JOB} sessions may take {slowest:?}: more than a try's {:?}, less \
             {spare:?} to spare",
            LIST_REVOKED_TOKENS.timeout()
        );
    }
}
