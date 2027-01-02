//! Postgres: a module's database, pools, and the migration runner.

mod common_read;
mod connections;
mod gate;
mod sure_writes;

use std::{
    collections::BTreeMap,
    env, fmt,
    future::{Future, poll_fn},
    io, iter, mem,
    net::IpAddr,
    num::NonZeroU32,
    ops,
    pin::pin,
    str::FromStr as _,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
    time::Duration,
};

use kernel::{
    AppError, Author, Change, ChangeFilter, Direction, Page, PageRequest, TenantId, TimeAndId,
    Timestamp,
};
use sqlx::{
    AssertSqlSafe, Connection as _, Decode, Encode, PgConnection, PgPool, Postgres, QueryBuilder,
    Transaction, Type,
    encode::IsNull,
    error::BoxDynError,
    migrate::{Migrate as _, MigrateError, Migrator},
    pool::PoolConnection,
    postgres::{
        PgArgumentBuffer, PgConnectOptions, PgDatabaseError, PgPoolOptions, PgSeverity, PgSslMode,
        PgTypeInfo, PgValueFormat, PgValueRef,
    },
    types::Uuid,
};
use time::{OffsetDateTime, macros::format_description};
use tokio::{
    task::JoinSet,
    time::{Instant, timeout},
};
use tracing::instrument::WithSubscriber as _;

pub use common_read::CommonRead;
use connections::Rows;
pub use connections::{Connections, Held};
pub use gate::waited_for_a_lock;
pub use sure_writes::SureWrites;

use crate::{
    cache::{Cache, Namespaced},
    config::is_loopback,
    tenants,
};

/// A module's database, as its Postgres adapters see it: a writer, and a
/// reader that may lag behind it.
///
/// - [`writer`](Self::writer) takes every write, and every read that must
///   see the latest writes: a read before a write, a read that decides
///   what a caller may do, a read of something just created.
/// - [`reader`](Self::reader) takes the reads that may be a moment out of
///   date, such as lists. It is a replica (`DATABASE_READ_URL`, or the
///   module's own `<MODULE>_DATABASE_READ_URL`) when one is configured, and
///   the writer otherwise. Within [`reading_from_writer`], it is the writer
///   too: `framework` runs a request there while its caller has just written,
///   so that their lists show what they wrote ([`ReadYourWrites`]).
///
/// Both give [`Connections`], which take the calls that sqlx's `&PgPool` does.
///
/// While tenants are on, they read and write the rows of whom the task works
/// for alone, which `framework` says of each request and each job
/// ([`tenants::working_for`]). Two kinds of code want other rows, and say so by
/// name:
///
/// - [`of_the_deployment`](Self::of_the_deployment), for tables that hold no
///   tenant's rows, such as people's accounts, whoever is served;
/// - [`across_tenants`](Self::across_tenants), for what goes over everybody's,
///   such as the renewal of keys. It is where to look in a review.
///
/// Cloning is cheap: both are handles to shared pools.
#[derive(Debug, Clone)]
pub struct Database {
    writer: PgPool,
    reader: PgPool,
    tenants: Tenants,
}

/// Whether there are tenants, and whose rows a [`Database`] then gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tenants {
    Off,
    /// Those of whom the task works for.
    OfTheTask,
    /// These, whomever the task works for.
    Only(Rows),
}

impl Database {
    pub fn new(writer: PgPool, reader: PgPool) -> Self {
        Self {
            writer,
            reader,
            tenants: Tenants::Off,
        }
    }

    /// The writer's connections.
    pub fn writer(&self) -> Connections<'_> {
        Connections::new(&self.writer, self.rows())
    }

    /// The replica's connections, or the writer's when there is none, or
    /// when the task runs within [`reading_from_writer`].
    pub fn reader(&self) -> Connections<'_> {
        let pool = if FROM_WRITER.try_with(|_| ()).is_ok() {
            &self.writer
        } else {
            &self.reader
        };
        Connections::new(pool, self.rows())
    }

    /// The tenant whose rows these are, as the column `tenant_id` has it: all
    /// zeros for the deployment's own. An adapter that signs a new row, or
    /// ties a value to what it holds, writes the column itself, with this;
    /// for any other, its default does. Fails where nobody said whom the task
    /// works for, and [across tenants](Self::across_tenants), where a row may
    /// be anybody's.
    pub fn tenant_id(&self) -> Result<Uuid, AppError> {
        match self.rows() {
            Rows::Deployments => Ok(Uuid::nil()),
            Rows::Tenants(tenant) => Ok(tenant.as_uuid()),
            Rows::Everyones => Err(AppError::internal(
                "a new row is somebody's, and this works across tenants",
            )),
            Rows::Unsaid => Err(AppError::internal(
                "nobody said whom this task works for, so whose row is meant",
            )),
        }
    }

    fn rows(&self) -> Rows {
        match self.tenants {
            Tenants::Off => Rows::Deployments,
            Tenants::Only(rows) => rows,
            Tenants::OfTheTask => match tenants::works_for() {
                Some(tenants::Whom::Tenant(tenant)) => Rows::Tenants(tenant),
                Some(tenants::Whom::Deployment) => Rows::Deployments,
                None => Rows::Unsaid,
            },
        }
    }

    /// The same database, in a deployment that has tenants: each statement
    /// reads and writes the rows of whom the task works for, and fails where
    /// nobody said whom.
    #[must_use]
    pub fn with_tenants(self) -> Self {
        Self {
            tenants: Tenants::OfTheTask,
            ..self
        }
    }

    /// Whether the deployment has tenants, and Postgres hides their rows.
    pub fn has_tenants(&self) -> bool {
        self.tenants != Tenants::Off
    }

    /// The same database, whomever the task works for: for tables that hold
    /// no tenant's rows, or of one that has some, the deployment's own.
    #[must_use]
    pub fn of_the_deployment(&self) -> Self {
        self.only(Rows::Deployments)
    }

    /// The same database, with the rows of `tenant` alone, whomever the task
    /// works for.
    #[must_use]
    pub fn of_tenant(&self, tenant: TenantId) -> Self {
        self.only(Rows::Tenants(tenant))
    }

    /// The same database, with everybody's rows, the deployment's own among
    /// them: for what goes over them all, and compares whose each is where it
    /// matters. Only tables that say they are
    /// [looked up across tenants](tenants::Table::looked_up_across) give
    /// them. Any other answers with an error.
    ///
    /// Name the tenant in each `INSERT` here: there is none to fill in.
    #[must_use]
    pub fn across_tenants(&self) -> Self {
        self.only(Rows::Everyones)
    }

    /// Has the rest of `tx`, whomever it was begun for, read and write the
    /// rows that this database gives: for a change to somebody's rows and to
    /// others' alike, which happens as a whole or not at all. It does nothing
    /// while tenants are off.
    ///
    /// ```
    /// # async fn example(
    /// #     db: platform::database::Database,
    /// #     role: uuid::Uuid,
    /// # ) -> Result<(), sqlx::Error> {
    /// let mut tx = db.writer().begin().await?;
    /// db.across_tenants().go_on_with(&mut tx).await?;
    /// sqlx::query("DELETE FROM clubs.members_roles WHERE role_id = $1")
    ///     .bind(role)
    ///     .execute(&mut *tx)
    ///     .await?;
    /// // And back to whom the task works for.
    /// db.go_on_with(&mut tx).await?;
    /// tx.commit().await
    /// # }
    /// ```
    pub async fn go_on_with(&self, tx: &mut Transaction<'_, Postgres>) -> Result<(), sqlx::Error> {
        if self.has_tenants() {
            self.rows().go_on(tx).await?;
        }
        Ok(())
    }

    fn only(&self, rows: Rows) -> Self {
        let tenants = match self.tenants {
            // All rows are the deployment's then, and nothing hides any.
            Tenants::Off => Tenants::Off,
            Tenants::OfTheTask | Tenants::Only(_) => Tenants::Only(rows),
        };
        Self {
            tenants,
            ..self.clone()
        }
    }
}

/// One pool for both: a database without a replica.
impl From<PgPool> for Database {
    fn from(pool: PgPool) -> Self {
        Self::new(pool.clone(), pool)
    }
}

tokio::task_local! {
    /// Set while a task runs within [`reading_from_writer`].
    static FROM_WRITER: ();
}

/// Runs `future` with every [`Database::reader`] answering its writer, so
/// that each read it makes sees the latest writes: for a caller who has
/// just written, whose lists must show it ([`ReadYourWrites`]). It holds
/// in the future's own task, and in none that the future spawns.
pub async fn reading_from_writer<F: Future>(future: F) -> F::Output {
    FROM_WRITER.scope((), future).await
}

/// A caller reads their own writes: for a window after they write, their
/// reads go to the writers, so that their next list shows what they wrote
/// while the replicas catch up, and the other callers' reads still go to
/// the replicas ([ADR 0087](../../../docs/adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)).
///
/// `framework` opens a caller's window after each request of theirs that may
/// have written ([`wrote`](Self::wrote)), and asks about it before each
/// other request ([`must_read_writer`](Self::must_read_writer)), which it
/// then runs within [`reading_from_writer`] while the window is open. The
/// windows are kept in a cache, under the caller's principal id, for
/// [`window`](Self::window): one that every instance shares, on its writer
/// alone, since a replica of it could miss a window just opened.
///
/// When the cache cannot be read, the caller's reads go to the writers,
/// which are always current: an outage moves the replicas' load to the
/// writers. When it cannot keep a window, that window is lost, and the
/// caller's next lists may miss what they wrote, once the cache can be
/// read. The two fail apart: a server out of memory, or whose ACL allows
/// `GET` alone, answers reads and refuses windows. Each is logged at
/// `WARN` as it starts and at `INFO` as it ends ([`Failing`]).
///
/// Cloning is cheap: clones share the cache.
#[derive(Clone)]
pub struct ReadYourWrites {
    cache: Arc<dyn Cache>,
    window: Duration,
    /// Whether windows cannot be read, and whether they cannot be opened.
    unread: Arc<Failing>,
    unopened: Arc<Failing>,
}

impl ReadYourWrites {
    /// Where the windows are kept in the cache: under
    /// `read-your-writes:<principal id>`.
    pub const NAMESPACE: &str = "read-your-writes";

    /// Windows of `window`, kept in `cache` under [`NAMESPACE`](Self::NAMESPACE).
    pub fn new(cache: Arc<dyn Cache>, window: Duration) -> Self {
        Self {
            cache: Arc::new(Namespaced::new(cache, Self::NAMESPACE)),
            window,
            unread: Arc::default(),
            unopened: Arc::default(),
        }
    }

    /// How long a caller's reads go to the writers after they write.
    pub fn window(&self) -> Duration {
        self.window
    }

    /// Opens `principal`'s window, for the whole [`window`](Self::window)
    /// from now, however much of an earlier one was left: they may have
    /// just written.
    pub async fn wrote(&self, principal: Uuid) {
        let opened = self
            .cache
            .set(&principal.to_string(), b"1", self.window)
            .await;
        // An error's `Debug` says what failed, naming the cache's variable,
        // never its URL.
        match opened {
            Ok(()) if self.unopened.ends(Instant::now()) => tracing::info!(
                "callers' windows of read-your-writes are opened again, as they write"
            ),
            Ok(()) => {}
            Err(err) if self.unopened.starts(Instant::now()) => tracing::warn!(
                error = ?err,
                "callers' windows of read-your-writes cannot be opened: until the cache keeps \
                 them, a signed-in caller's lists may miss what they just wrote"
            ),
            Err(err) => tracing::debug!(error = ?err, "a window of read-your-writes was lost"),
        }
    }

    /// Whether `principal`'s window is open, so that their reads must go to
    /// the writers: also when the cache cannot say.
    pub async fn must_read_writer(&self, principal: Uuid) -> bool {
        let window = self.cache.get(&principal.to_string()).await;
        match &window {
            Ok(_) if self.unread.ends(Instant::now()) => tracing::info!(
                "callers' windows of read-your-writes can be read again: lists outside them \
                 read from the replicas"
            ),
            Ok(_) => {}
            Err(err) if self.unread.starts(Instant::now()) => tracing::warn!(
                error = ?err,
                "callers' windows of read-your-writes cannot be read: until the cache answers, \
                 every signed-in caller's lists read from the writers"
            ),
            Err(err) => tracing::debug!(
                error = ?err,
                "a window of read-your-writes could not be read; the reads go to the writers"
            ),
        }
        // Open, unless the cache says that it is not.
        !matches!(window, Ok(None))
    }
}

/// Whether something keeps failing, so that it is logged as it starts and
/// as it ends, not for each request.
///
/// It ends with the first success once none has failed for
/// [`QUIET`](Self::QUIET). A cache server that is asked for more than it
/// keeps up with fails some requests and answers others, by turns: with the
/// next success as the end, whoever sends the most requests would decide
/// how much is logged.
#[derive(Debug, Default)]
pub(crate) struct Failing {
    /// When it last failed, until it has ended.
    last: Mutex<Option<Instant>>,
}

impl Failing {
    const QUIET: Duration = Duration::from_secs(5);

    /// Whether the failure at `now` is the first.
    pub(crate) fn starts(&self, now: Instant) -> bool {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(now)
            .is_none()
    }

    /// Whether the success at `now` is its end.
    pub(crate) fn ends(&self, now: Instant) -> bool {
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        last.take_if(|last| now.duration_since(*last) >= Self::QUIET)
            .is_some()
    }
}

/// Written by hand: a cache has nothing worth logging.
impl fmt::Debug for ReadYourWrites {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadYourWrites")
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

/// A pool for `url` that connects on first use. Fails only if the URL is
/// not a valid connection string, or has `statement-cache-capacity=0`;
/// [`ping`] it to know that it answers.
///
/// With a `minimum` above 0, it is a pool whose caller keeps that many of
/// its connections open, with [`open_minimum`] and [`close_unanswering`]
/// (ADR 0136): sqlx closes none of its connections for being idle then.
/// With 0, it opens each as a query first needs it, and closes one that
/// nobody used for 10 minutes. Either way, a connection that has lived for
/// 30 minutes is closed as it is given back, but no more than one of the
/// pool's every 5 seconds, so that those opened together are not all closed
/// together. sqlx's own minimum stays 0: with one, each connection that it
/// closes starts a task that opens others up to that minimum, and while
/// Postgres refuses them, each task holds a place of the pool for up to 5
/// minutes, asleep between tries for up to a minute, so that requests may
/// find no place free for that long after Postgres takes connections again.
///
/// A server off this machine must prove over TLS that it is the one that
/// `url` names, unless the URL or `PGSSLMODE` names another `sslmode`
/// (ADR 0135): without that proof, the pool sends it nothing.
///
/// A connection pooler, such as PgBouncer, may stand between the pool and
/// Postgres, and give each connection of its own to another client after
/// each transaction (ADR 0113). So:
///
/// - Connections start without `extra_float_digits`, which sqlx sets by
///   default and PgBouncer refuses unless it is told to ignore it. Since
///   Postgres 12, a float is written with every digit it needs without it.
/// - Every statement has a name (ADR 0125). With
///   `statement-cache-capacity=0`, sqlx sends them without one: it prepares
///   a statement in one round trip and runs it in the next, and in between,
///   another client may prepare its own on the same connection. That one
///   then runs, with the first client's values, and without an error where
///   both take the same types.
///
/// A statement waits [`LOCK_WAIT`] at most for a lock that another
/// transaction holds, then fails, with nothing changed
/// ([`OwnSessions`]).
pub fn pool(url: &str, max_connections: NonZeroU32, minimum: u32) -> Result<PgPool, sqlx::Error> {
    let sessions = OwnSessions::default();
    pool_of(url, max_connections, minimum, &sessions)
}

/// [`pool`], whose connections limit their statements' waits for as long as
/// `sessions` says that what one sets stays with it.
pub(crate) fn pool_of(
    url: &str,
    max_connections: NonZeroU32,
    minimum: u32,
    sessions: &OwnSessions,
) -> Result<PgPool, sqlx::Error> {
    let retiring = Retiring::new(LIFETIME, KEEP_EVERY);
    pool_retiring(url, max_connections, minimum, retiring, sessions)
}

/// How long a statement waits for a lock that another transaction holds, on
/// a table, an index or a row, or of a number (ADR 0247).
///
/// Nothing in this process can end that wait: given up on here, a statement
/// goes on waiting in Postgres, and keeps its connection as long. So while
/// somebody locks one table, each request that needs it would take one more,
/// until the pool had none left for any module.
///
/// A statement that may rightly wait for longer sets its own, in its own
/// transaction: `SET LOCAL lock_timeout`.
pub const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Has the session wait [`LOCK_WAIT`] at most for each lock, where nobody has
/// said how long it does: neither its role, its database or its URL, whatever
/// they say, 0 included, which is for good, nor the server's settings, but
/// for 0 there, which is what Postgres does without any.
const LIMIT_LOCK_WAITS: &str = "SELECT set_config(name, '2s', false) FROM pg_settings \
     WHERE name = 'lock_timeout' AND setting = '0' \
       AND source IN ('default', 'environment variable', 'configuration file', 'command line')";

/// Whether each connection of a pool has a session of its own, in which what
/// it sets as it opens stays with it: unless [`lending`] finds a connection
/// pooler that lends its own for one transaction at a time
/// ([`Lending::Transactions`]). There, other clients would get what one sets,
/// so the pool sets nothing, and its role has to ([`Found::waits_for_good`]).
///
/// Cloning is cheap: clones say the same.
#[derive(Debug, Clone)]
pub(crate) struct OwnSessions(Arc<AtomicBool>);

impl Default for OwnSessions {
    fn default() -> Self {
        Self(Arc::new(AtomicBool::new(true)))
    }
}

impl OwnSessions {
    /// They have none: the connections that the pool opens from now on set
    /// nothing.
    pub(crate) fn are_lent(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// How long a connection lives before its pool closes it as it is given
/// back, as sqlx's own `max_lifetime` would: Postgres then frees what a
/// session gathers over time.
const LIFETIME: Duration = Duration::from_secs(30 * 60);

/// [`pool_of`], whose connections `retiring` closes once they have lived
/// their time.
pub(crate) fn pool_retiring(
    url: &str,
    max_connections: NonZeroU32,
    minimum: u32,
    retiring: Retiring,
    sessions: &OwnSessions,
) -> Result<PgPool, sqlx::Error> {
    let mut options = PgConnectOptions::from_str(url)?.extra_float_digits(None);
    if turns_statement_names_off(url) {
        return Err(sqlx::Error::Configuration(
            "statement-cache-capacity=0 leaves statements without a name, and through a \
             connection pooler a request could then run another request's statement: leave it out"
                .into(),
        ));
    }
    if must_prove_who_it_is(url, &options, |name| env::var(name).ok()) {
        options = options.ssl_mode(PgSslMode::VerifyFull);
    }
    let retiring = Arc::new(retiring);
    let sessions = sessions.clone();
    let mut pool = PgPoolOptions::new()
        .max_connections(max_connections.get())
        .acquire_timeout(Duration::from_secs(5))
        .after_connect(move |connection, _| {
            let own = sessions.0.load(Ordering::Relaxed);
            Box::pin(async move {
                if own {
                    // In one round trip, and under no name: `raw_sql` prepares
                    // nothing.
                    sqlx::raw_sql(LIMIT_LOCK_WAITS).execute(connection).await?;
                }
                Ok(())
            })
        })
        // sqlx's own would close at once every connection opened together,
        // as a pool that keeps a minimum opens them as `serve` starts: for a
        // while then, a request may find none idle, and open its own.
        .max_lifetime(None)
        .after_release(move |_, released| {
            let keeps = !retiring.retires(released.age);
            Box::pin(async move { Ok(keeps) })
        });
    if minimum > 0 {
        // The keeper asks idle connections only while nobody uses the pool,
        // which counts as use: sqlx would otherwise close those that
        // requests leave idle for 10 minutes while they keep the pool in
        // use, for the keeper to open again.
        pool = pool.idle_timeout(None);
    }
    Ok(pool.connect_lazy_with(options))
}

/// A pool of one connection with `pool`'s settings, the proof of who the
/// server is included, for checks that take connections of their own and
/// leave `pool` as it was, as [`lending`] does, and for migrations, which wait
/// for their locks for as long as they say: its session has no
/// [`LOCK_WAIT`]. Every pool is made here or by [`pool`].
fn pool_of_one_like(pool: &PgPool) -> PgPool {
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(pool.options().get_acquire_timeout())
        .connect_lazy_with((*pool.connect_options()).clone())
}

/// When a pool closes its connections that have lived their time, as they
/// are given back: one at a time, `apart` from each other, so that those
/// opened together, as a pool that keeps a minimum opens them, are replaced
/// one after another (ADR 0136).
#[derive(Debug)]
pub(crate) struct Retiring {
    /// How long a connection lives before it may be closed.
    lifetime: Duration,
    /// How long after one is closed the next may be.
    apart: Duration,
    /// When the last was closed.
    last: Mutex<Option<Instant>>,
}

impl Retiring {
    pub(crate) fn new(lifetime: Duration, apart: Duration) -> Self {
        Self {
            lifetime,
            apart,
            last: Mutex::new(None),
        }
    }

    /// Whether a connection of `age`, given back now, is closed.
    fn retires(&self, age: Duration) -> bool {
        if age < self.lifetime {
            return false;
        }
        let now = Instant::now();
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|last| now.duration_since(last) < self.apart) {
            return false;
        }
        *last = Some(now);
        true
    }
}

/// Opens connections of `pool` until it holds `minimum`, one after another,
/// each within the time that a request waits for one, and lends each as
/// soon as it is open (ADR 0136): as `serve` starts, before readiness says
/// yes, since a pool opens none by itself, and a flood can leave it no time
/// to later; and every [`KEEP_EVERY`] while it runs. Within that time, sqlx
/// tries again where Postgres refuses the connection, or answers that it is
/// starting or takes no more connections. So, while Postgres takes none,
/// this holds one place of the pool, for that time at most, and leaves the
/// others to requests.
///
/// Fails where the pool holds fewer than `minimum` as it ends, and says how
/// many it held then: with the error of the first that did not open, or,
/// where each opened, because connections closed, or requests gave them
/// back to be lent again, as fast as it opened others. sqlx counts a place
/// from before its connection opens, so a pool that requests fill holds its
/// minimum as far as this can tell, though Postgres may refuse each.
///
/// The pool lends an idle connection before it opens one. So, as each
/// starts to open, this takes the idle ones, and once it has started, asks
/// each for an answer and gives it back, or closes it, as
/// [`close_unanswering`] does, which takes a round trip: while it opens,
/// however long that takes, requests take the idle ones, as they would
/// otherwise open their own, and fail where Postgres takes no more
/// connections, or where a flood leaves no time to open one. Each that it
/// opens goes back within the time that a request waits for a connection,
/// or is dropped: none of them waits on sqlx's own question without end.
pub async fn open_minimum(pool: &PgPool, minimum: u32) -> Result<(), (u32, sqlx::Error)> {
    match open_minimum_closing(pool, minimum, false).await.1 {
        Pass::Short(held, error) => Err((held, error)),
        Pass::Holds | Pass::Unknown(..) => Ok(()),
    }
}

/// What a pass of the keeper found of its pool (ADR 0136).
#[derive(Debug)]
pub(crate) enum Pass {
    /// The pool holds its minimum: as the pass ends, at least that many of
    /// its connections are idle, each of which answered in the pass, and
    /// the pass's own attempt, if it made one, did not fail.
    Holds,
    /// The pool holds fewer than its minimum as the pass ends: how many,
    /// and why.
    Short(u32, sqlx::Error),
    /// The pool counts its minimum, but the pass cannot tell whether it
    /// holds it: requests used the pool, so that fewer than the minimum of
    /// its connections are idle as the pass ends, or the keeper did not ask
    /// each of the idle ones, or its own attempt failed. sqlx counts a
    /// place from before its connection opens, so that requests that
    /// Postgres refuses fill it as well as open connections do. How many it
    /// counts, and the error of the pass's own attempt, if it made one,
    /// such as one that gave up waiting for a place behind requests.
    Unknown(u32, Option<sqlx::Error>),
}

/// How many of the idle connections that the keeper asked for an answer
/// gave one, and how many gave none, and were closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asked {
    /// Those that answered, and went back to the pool.
    pub answered: u32,
    /// Those that gave no answer, and were closed.
    pub closed: u32,
}

impl ops::AddAssign for Asked {
    fn add_assign(&mut self, other: Self) {
        self.answered += other.answered;
        self.closed += other.closed;
    }
}

/// [`open_minimum`], what it asked of the idle connections that it took,
/// and what the pass found: `asked_each` says whether
/// [`close_unanswering`], just before, took each idle connection of the
/// pool, and asked it.
///
/// The pass holds the minimum ([`Pass::Holds`]) only where it ends with at
/// least that many connections idle, each of which answered in the pass,
/// and its own attempt, if it made one, did not fail. sqlx makes a
/// connection idle only once it answered: as it opened, or as it was given
/// back, when sqlx asks it before it lends it again. But one that sat idle
/// through the pass answered before it, maybe before Postgres ended it, or
/// the network stopped carrying it: so the idle connections count only
/// where the pass took each, and asked it, as [`close_unanswering`] does
/// where nobody uses the pool, or as this does as it starts to open one.
/// Once this has waited for what it asked, nothing that the pass took is
/// out. Places that requests hold, in use or still opening, prove nothing.
pub(crate) async fn open_minimum_closing(
    pool: &PgPool,
    minimum: u32,
    asked_each: bool,
) -> (Asked, Pass) {
    let minimum = minimum.min(pool.options().get_max_connections());
    let mut asking = JoinSet::new();
    let mut asked = Asked::default();
    let mut opened = 0;
    let result = open_until(pool, minimum, &mut asking, &mut asked, &mut opened).await;
    asked += answers(&mut asking).await;
    let held = pool.size();
    let idle = u32::try_from(pool.num_idle()).unwrap_or(u32::MAX);
    let pass = if held < minimum {
        Pass::Short(
            held,
            result.err().unwrap_or_else(|| {
                sqlx::Error::Io(io::Error::other(
                    "connections closed, or requests gave them back to be lent again, as fast \
                     as it opened others",
                ))
            }),
        )
    } else if result.is_ok() && (asked_each || opened > 0) && idle >= minimum {
        // Where it opened one, it took each idle connection as it started.
        Pass::Holds
    } else {
        // Requests used the pool, and it counted its minimum, or a request
        // took a place that freed up before the keeper did, and the pass
        // gave up behind it: whether their connections open, or Postgres
        // refuses each, the pool counts the same.
        Pass::Unknown(held, result.err())
    };
    (asked, pass)
}

/// What [`open_minimum`] does: each idle connection that it takes is asked,
/// and given back or closed, in a task of `asking`; `asked` counts what
/// those that ended said, and `opened` the connections that it opened.
async fn open_until(
    pool: &PgPool,
    minimum: u32,
    asking: &mut JoinSet<bool>,
    asked: &mut Asked,
    opened: &mut u32,
) -> Result<(), sqlx::Error> {
    let patience = pool.options().get_acquire_timeout();
    // Bounded: one that sqlx gives back just as another starts to open is
    // lent to it, and none opens.
    for _ in 0..minimum.saturating_mul(2) {
        // The pool counts each that the last took until it is back or
        // closed: most often, it is by now, since a question takes fewer
        // round trips than opening a connection.
        *asked += answers(asking).await;
        if pool.size() >= minimum {
            break;
        }
        let idle: Vec<_> = iter::from_fn(|| pool.try_acquire()).collect();
        let mut opening = pin!(pool.acquire());
        // Once: it takes a place in the pool, finds no idle connection, and
        // starts to open one.
        let started = poll_fn(|context| Poll::Ready(opening.as_mut().poll(context))).await;
        for connection in idle {
            asking.spawn(ask_and_give_back(connection, patience).with_current_subscriber());
        }
        let connection = match started {
            Poll::Ready(connection) => connection,
            Poll::Pending => opening.await,
        }?;
        *opened += 1;
        // Lent as soon as it is open: the next to open takes the idle ones
        // first.
        give_back(connection, patience).await;
    }
    Ok(())
}

/// Waits for each task of `asking` to end, and says how many of the
/// connections that they asked answered, and how many gave no answer, and
/// were closed.
async fn answers(asking: &mut JoinSet<bool>) -> Asked {
    let mut asked = Asked::default();
    while let Some(answered) = asking.join_next().await {
        match answered {
            Ok(true) => asked.answered += 1,
            Ok(false) => asked.closed += 1,
            // A task that panics drops its connection, which sqlx gives
            // back: it says nothing of Postgres.
            Err(_) => {}
        }
    }
    asked
}

/// Asks each idle connection of `pool` for an answer, as sqlx does before
/// it lends one, all at once, while nobody uses the pool, and closes those
/// that give none within the time that a request waits for a connection;
/// returns how many answered, and how many it closed. `Resources` runs it
/// every [`KEEP_EVERY`], then
/// [`open_minimum`], for each pool of `serve` that keeps a minimum
/// (ADR 0136).
///
/// sqlx sees nothing of a connection that Postgres ends while it waits in
/// the pool, as when Postgres restarts or fails over, nor of one that the
/// network no longer carries, until a request takes it: then sqlx asks it
/// for an answer, and opens another in its place where it gets an error,
/// but where the network carries nothing, the request waits for that
/// answer until it gives up. A pool in use is left to its requests, which
/// take its idle connections in turn, and have sqlx ask each first.
///
/// Each that answers goes back to the pool, or is closed where it has lived
/// its time, so that [`open_minimum`] then opens what is missing: never to
/// wait on sqlx's own question without end. Returns once each is back or
/// closed: on a runtime that a flood keeps busy, maybe long after it began,
/// since each connection's time starts as its question goes.
pub async fn close_unanswering(pool: &PgPool) -> Asked {
    let patience = pool.options().get_acquire_timeout();
    if u32::try_from(pool.num_idle()).ok() != Some(pool.size()) {
        return Asked::default();
    }
    let mut asking = JoinSet::new();
    for connection in iter::from_fn(|| pool.try_acquire()) {
        asking.spawn(ask_and_give_back(connection, patience).with_current_subscriber());
    }
    answers(&mut asking).await
}

/// Asks `connection`, which the keeper took idle from its pool, for an
/// answer, as sqlx does before it lends one, within `patience` of asking,
/// and gives it back where it answers, with [`give_back`]; otherwise closes
/// it, within `patience` again, with nothing logged: once this returns, the
/// pool no longer counts it. Returns whether it answered.
///
/// Its time starts as it asks, not as it is called: on a runtime that a
/// flood keeps busy, a task may wait to run for longer than that, and a
/// connection that answers at once would seem to answer nothing.
async fn ask_and_give_back(mut connection: PoolConnection<Postgres>, patience: Duration) -> bool {
    let answered = matches!(timeout(patience, connection.ping()).await, Ok(Ok(())));
    if answered {
        give_back(connection, patience).await;
    } else {
        // Broken, or still waiting for its answer: what it says as it closes
        // tells nothing more. Dropped, unclosed, past `patience`.
        let _closed = timeout(patience, connection.close()).await;
    }
    answered
}

/// Gives `connection`, which the keeper holds, back to its pool, as sqlx
/// does when one is dropped, but within `patience`: past it, the connection
/// is dropped, and its place is free. sqlx first asks it for an answer, with
/// no time limit, and, where the network carries nothing, would keep its
/// place in the pool until the operating system gives up on it, after about
/// 15 minutes.
async fn give_back(mut connection: PoolConnection<Postgres>, patience: Duration) {
    // What dropping it runs in a task of sqlx's (`PoolConnection`'s `Drop`),
    // run here instead: it takes the connection from the handle, which does
    // nothing more as it is dropped; dropped before it ends, it drops the
    // connection, and the place with it. sqlx's listener gives its
    // connections back so.
    if timeout(patience, connection.return_to_pool())
        .await
        .is_err()
    {
        tracing::debug!("a connection that the keeper gave back gave no answer: it is closed");
    }
}

/// How often `Resources` keeps each pool's minimum open, with
/// [`close_unanswering`] and [`open_minimum`].
pub const KEEP_EVERY: Duration = Duration::from_secs(5);

/// Whether `url` turns off sqlx's cache of prepared statements, and so
/// their names, which only the cache uses.
fn turns_statement_names_off(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.query_pairs()
            .any(|(name, value)| name == "statement-cache-capacity" && value.parse() == Ok(0_usize))
    })
}

/// Whether the server at `url`, which sqlx reads as `options`, is off this
/// machine, and nothing says how far to trust it: no `sslmode` in the URL,
/// nor in `PGSSLMODE`, which `environment` reads, as sqlx does. sqlx's own
/// default there, `prefer`, takes any certificate, and goes on in clear with
/// a server that offers no TLS, so whoever is on the way could pose as the
/// server, and ask for the password.
///
/// This machine is a Unix socket, or a loopback host: one whose `hostaddr`,
/// the address that sqlx then connects to in its place, is another machine's
/// is not.
fn must_prove_who_it_is(
    url: &str,
    options: &PgConnectOptions,
    environment: impl Fn(&str) -> Option<String>,
) -> bool {
    let url = reqwest::Url::parse(url).ok();
    // sqlx takes the parameters in turn, so the last of a name counts.
    let parameter = |names: &[&str]| {
        let parameters = url.iter().flat_map(reqwest::Url::query_pairs);
        parameters
            .filter(|(name, _)| names.contains(&name.as_ref()))
            .last()
            .map(|(_, value)| value.into_owned())
    };
    // sqlx passes over a PGSSLMODE that it cannot read.
    let named = parameter(&["sslmode", "ssl-mode"]).is_some()
        || environment("PGSSLMODE").is_some_and(|mode| mode.parse::<PgSslMode>().is_ok());

    let host = options.get_host();
    let socket = options.get_socket().is_some() || host.starts_with('/');
    // It passes over such a PGHOSTADDR too.
    let address = parameter(&["hostaddr"])
        .or_else(|| environment("PGHOSTADDR").filter(|address| address.parse::<IpAddr>().is_ok()));
    let loopback = is_loopback(host) && address.is_none_or(|address| is_loopback(&address));
    !(named || socket || loopback)
}

/// Whether a connection failed with `err` for want of TLS: the server offers
/// none, or did not prove who it is.
pub fn failed_over_tls(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Tls(_) => true,
        // What rustls says of the server's certificate, or of its answers.
        sqlx::Error::Io(err) => err.kind() == io::ErrorKind::InvalidData,
        _ => false,
    }
}

/// How connections to a database reach Postgres, as [`lending`] finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lending {
    /// Each has a session of its own: straight to Postgres, or through a
    /// connection pooler in session mode.
    Sessions,
    /// A pooler lends its own connections for one transaction at a time, and
    /// keeps the prepared statements of its clients apart, by names of its
    /// own.
    Transactions,
    /// A pooler lends them so, and gives those statements no names of its own,
    /// as PgBouncer does before 1.21 or with `max_prepared_statements = 0`, or
    /// one of several poolers that share the address does. The names that
    /// sqlx gives are the same on every connection, `sqlx_s_1` and so on, so a
    /// request can run another request's statement, with its own values
    /// (ADR 0125).
    MixedStatements,
}

/// What [`lending`] finds of a database's connections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub lending: Lending,
    /// The isolation level at which one of them runs a transaction that names
    /// none, where that is not `READ COMMITTED` (ADR 0130).
    pub isolation: Option<String>,
    /// Whether a statement on one of them, which sets nothing itself, waits
    /// for a lock for as long as another transaction holds it: no
    /// `lock_timeout` is in force there (ADR 0247).
    pub waits_for_good: bool,
}

impl Found {
    /// Nothing else that the connections show can be told: the answers may
    /// be those of another client's statement.
    const MIXED: Self = Self {
        lending: Lending::MixedStatements,
        isolation: None,
        waits_for_good: false,
    };
}

/// How connections to `pool`'s database reach Postgres, and what sessions
/// they find there. Fails when the database does not answer, as [`ping`] does,
/// or leaves one of two connections at once without an answer for as long as
/// `pool` waits for a connection, as a pooler in session mode does with only
/// one left.
///
/// Each connection here is a new one, of a pool of its own with `pool`'s
/// settings, and does not go back: the checks leave `pool` as it was, with
/// no connection that they opened, nor one less of those that it keeps open
/// (ADR 0136). One stays, while eight others come and go. So many come
/// since several poolers may share one address: of nine connections to
/// eight poolers, two reach the same one.
pub async fn lending(pool: &PgPool) -> Result<Found, sqlx::Error> {
    let pool = &pool_of_one_like(pool);
    let mut stays = Client::connect(pool).await?;
    let mut found = stays.lending().await?;
    if found.lending == Lending::MixedStatements {
        return Ok(Found::MIXED);
    }
    for _ in 1..=8 {
        let mut visitor = Client::connect(pool).await?;
        for client in [&mut visitor, &mut stays] {
            // An answer that differs comes from another of several poolers at
            // the address, and one of the two passes sqlx's names on.
            let again = client.lending().await?;
            if again.lending != found.lending {
                return Ok(Found::MIXED);
            }
            found.isolation = found.isolation.or(again.isolation);
            found.waits_for_good |= again.waits_for_good;
        }
        visitor.leave().await;
    }
    stays.leave().await;
    Ok(found)
}

/// One of the connections of [`lending`], with a statement of its own.
struct Client {
    connection: PgConnection,
    /// In the statement and in what it answers, and in no other client's.
    mark: Uuid,
    /// How many times this client ran the statement.
    ran: u32,
    /// How long this client waits for an answer.
    patience: Duration,
}

impl Client {
    async fn connect(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self {
            connection: pool.acquire().await?.detach(),
            mark: Uuid::now_v7(),
            ran: 0,
            patience: pool.options().get_acquire_timeout(),
        })
    }

    /// Runs the statement, and says what its answer shows.
    async fn lending(&mut self) -> Result<Found, sqlx::Error> {
        self.ran += 1;
        let mark = self.mark;
        // Whose statement ran, how many statements the session ran, this one
        // included, since each run takes a generic plan or a custom one, the
        // isolation level there, how long a statement waits for a lock, and by
        // which name the session knows the statement. The mark is part of the
        // text, since a value would come with whichever statement ran.
        let sql = format!(
            "SELECT concat('{mark}|', sum(generic_plans + custom_plans), '|', \
             current_setting('default_transaction_isolation'), '|', \
             current_setting('lock_timeout'), '|', \
             max(name) FILTER (WHERE statement LIKE '%{mark}%')) FROM pg_prepared_statements"
        );

        let answer = sqlx::query_scalar::<_, String>(AssertSqlSafe(sql));
        match timeout(self.patience, answer.fetch_one(&mut self.connection)).await {
            Ok(Ok(answer)) => Ok(self.shown_by(&answer)),
            Ok(Err(err)) if comes_of_another_statement(&err) => Ok(Found::MIXED),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(sqlx::Error::Io(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "one of two connections at once got no answer within {:?}: a connection \
                     pooler may have fewer than two left",
                    self.patience
                ),
            ))),
        }
    }

    fn shown_by(&self, answer: &str) -> Found {
        let mut parts = answer.splitn(5, '|');
        let mut part = || parts.next().unwrap_or_default();
        let (mark, ran, level, lock_timeout, name) = (part(), part(), part(), part(), part());
        if mark != self.mark.to_string() {
            return Found::MIXED;
        }
        let lending = match name {
            "sqlx_s_1" if ran == self.ran.to_string() => Lending::Sessions,
            // What a pooler adds to sqlx's name may be the same for every
            // client, and a session lists no statement without a name.
            _ if name.contains("sqlx_s_") || name.is_empty() => Lending::MixedStatements,
            _ => Lending::Transactions,
        };
        // Postgres runs the second as the first.
        let committed = matches!(level, "read committed" | "read uncommitted");
        Found {
            lending,
            isolation: (!committed).then(|| level.to_owned()),
            waits_for_good: lock_timeout == "0",
        }
    }

    /// Closes the connection. It answered all it was asked, so an error now
    /// says nothing of the database.
    async fn leave(self) {
        let _ = self.connection.close().await;
    }
}

/// Whether `err`, where the statement of a [`Client`] should have answered,
/// comes of someone else's: that one's name was in the way, or it ran in its
/// place. A client's own takes no value, and answers one row, of one text.
fn comes_of_another_statement(err: &sqlx::Error) -> bool {
    match err {
        // The name "already exists", "does not exist", or "requires" values.
        // PgBouncer's own errors have the last code too, but they are fatal.
        sqlx::Error::Database(err) => {
            err.try_downcast_ref::<PgDatabaseError>()
                .is_some_and(|err| {
                    matches!(err.code(), "42P05" | "26000" | "08P01")
                        && err.severity() == PgSeverity::Error
                })
        }
        sqlx::Error::RowNotFound | sqlx::Error::ColumnDecode { .. } => true,
        _ => false,
    }
}

/// The advisory lock that a process holds while it migrates a database, so
/// that processes that migrate at once take turns ([`migrate`]). Its key is
/// a number, not text: `cargo xtask rename` would rewrite Bento's name in
/// it, and so change its length, and the key that RB-01's query looks for.
/// It is above every key of sqlx's own lock, `0x3d32ad9e` times a CRC-32 of
/// the database's name, so the two never collide.
/// `pg_locks` shows it as the advisory lock whose `classid` is 1650814580,
/// `objid` 1869441383 and `objsubid` 1, `granted` to the session that holds
/// it. A lock on the two `int4` keys 1650814580 and 1869441383 shows the
/// same `classid` and `objid`, with `objsubid` 2, and blocks no process
/// that migrates; a session that waits for this lock within a statement
/// shows it with `granted` false. [`MIGRATION_LOCK_HOLDERS`] names the
/// session that holds it.
pub const MIGRATION_LOCK: i64 = 0x6265_6e74_6f6d_6967;

/// How long a process that waits for [`MIGRATION_LOCK`] waits between two
/// tries.
const MIGRATION_LOCK_RETRY: Duration = Duration::from_millis(100);

/// The sessions that hold [`MIGRATION_LOCK`] in the current database:
/// RB-01's query, which names the process that a waiting one waits for.
/// Postgres shows another role's `backend_start` as null, unless the login
/// may read all statistics (`pg_read_all_stats`).
const MIGRATION_LOCK_HOLDERS: &str = "SELECT a.pid, a.application_name, a.backend_start \
     FROM pg_locks l JOIN pg_stat_activity a USING (pid) \
     WHERE l.locktype = 'advisory' AND l.classid = 1650814580 AND l.objid = 1869441383 \
     AND l.objsubid = 1 AND l.granted AND a.datname = current_database()";

/// Why [`migrate`] failed.
#[derive(Debug, thiserror::Error)]
pub enum MigrationError {
    /// sqlx's migrator, or the database, failed.
    #[error(transparent)]
    Migrate(#[from] MigrateError),
    /// Another process held [`MIGRATION_LOCK`] for `timeout`, the session's
    /// `setting`: the smaller of its `lock_timeout` and `statement_timeout`
    /// that is not 0. So this one gave up, as a statement that waited for
    /// the lock would have. `holders` names the sessions that held it then,
    /// as [`MIGRATION_LOCK_HOLDERS`] does, or says why it could not.
    #[error(
        "waited {timeout:?}, the session's {setting}, for another process to finish migrating \
         this database; {holders}"
    )]
    LockTimeout {
        setting: &'static str,
        timeout: Duration,
        holders: String,
    },
}

impl From<sqlx::Error> for MigrationError {
    fn from(error: sqlx::Error) -> Self {
        Self::Migrate(error.into())
    }
}

/// Applies each module's pending migrations, in the order given.
///
/// Every module keeps its migration history in its own schema
/// (`<module>._sqlx_migrations`, set in that module's `sqlx.toml`), so the
/// modules' migration versions never collide, in one database or several.
///
/// Processes that migrate a database at once take turns, with
/// [`MIGRATION_LOCK`]. On one connection, outside a transaction, a process
/// tries the lock with `pg_try_advisory_lock` every
/// [`MIGRATION_LOCK_RETRY`] until it is free, and logs at `INFO`, once,
/// that it waits. So it never waits within a statement, as sqlx waits for
/// its own lock: a statement that waits keeps its snapshot, which
/// `CREATE INDEX CONCURRENTLY` waits to end, so it would deadlock with a
/// process that builds an index, and Postgres would stop one of the two,
/// leaving the index invalid if it stopped the build (KI-26). With the lock
/// held, the process runs each migrator on that connection, then frees the
/// lock. sqlx's lock stays on: each migrator takes it, and only a process
/// of a release before this lock, which still waits for it within a
/// statement, can hold it then.
///
/// Where the session sets `lock_timeout` or `statement_timeout`, the
/// process gives up once the smaller that is not 0 has passed since its
/// first try, as a statement that waited for the lock would, with
/// [`MigrationError::LockTimeout`], which names the session that holds the
/// lock. With neither set, the default, it waits until the lock is free.
///
/// The connection is one of its own, made as `pool` makes its own, but
/// without the [`LOCK_WAIT`] that those have: a migration says itself how long
/// it waits for a lock. It is closed as this ends, whatever came of it: sqlx
/// keeps its own lock when a migration fails, and Postgres frees a session's
/// locks only when the session ends.
///
/// Await it rather than spawn it: the compiler cannot show that its future
/// is `Send`, as for any `Migrator::run` on a connection.
pub async fn migrate(pool: &PgPool, migrators: &[&Migrator]) -> Result<(), MigrationError> {
    let mut connection = pool_of_one_like(pool).acquire().await?.detach();
    let migrated = migrate_in_turn(&mut connection, migrators).await;
    // The session ends with the connection, whether or not it closes cleanly:
    // the error that matters is the migration's.
    let _ = connection.close().await;
    migrated
}

/// [`migrate`], on the connection that takes [`MIGRATION_LOCK`].
async fn migrate_in_turn(
    connection: &mut PgConnection,
    migrators: &[&Migrator],
) -> Result<(), MigrationError> {
    take_migration_lock(connection).await?;
    for migrator in migrators {
        migrator.run(&mut *connection).await?;
    }
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(MIGRATION_LOCK)
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Takes [`MIGRATION_LOCK`] on `connection`, trying it until it is free,
/// or until the session's [`LockWaitLimit`] has passed since the first try.
async fn take_migration_lock(connection: &mut PgConnection) -> Result<(), MigrationError> {
    let limit = LockWaitLimit::of(connection).await?;
    let first_try = Instant::now();
    let mut waiting = false;
    while !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)")
        .bind(MIGRATION_LOCK)
        .fetch_one(&mut *connection)
        .await?
    {
        let mut pause = MIGRATION_LOCK_RETRY;
        if let Some(LockWaitLimit { setting, timeout }) = limit {
            let waited = first_try.elapsed();
            if waited >= timeout {
                return Err(MigrationError::LockTimeout {
                    setting,
                    timeout,
                    holders: migration_lock_holders(connection).await,
                });
            }
            pause = pause.min(timeout.saturating_sub(waited));
        }
        if !waiting {
            tracing::info!("another process is migrating this database; waiting for it to finish");
            waiting = true;
        }
        tokio::time::sleep(pause).await;
    }
    Ok(())
}

/// How long a session lets a statement wait for a lock: the smaller of its
/// `lock_timeout` and `statement_timeout`, each of which 0 turns off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LockWaitLimit {
    /// `lock_timeout` or `statement_timeout`.
    setting: &'static str,
    timeout: Duration,
}

impl LockWaitLimit {
    /// The session's limit, from its settings.
    async fn of(connection: &mut PgConnection) -> Result<Option<Self>, sqlx::Error> {
        let (lock_timeout, statement_timeout) = sqlx::query_as::<_, (i64, i64)>(
            "SELECT \
             (EXTRACT(EPOCH FROM current_setting('lock_timeout')::interval) * 1000)::bigint, \
             (EXTRACT(EPOCH FROM current_setting('statement_timeout')::interval) * 1000)::bigint",
        )
        .fetch_one(connection)
        .await?;
        Ok(Self::from_millis(lock_timeout, statement_timeout))
    }

    /// The limit that `lock_timeout` and `statement_timeout`, in
    /// milliseconds, set: the smaller that is above 0, `lock_timeout` when
    /// they are equal. `None` when neither is, as by default.
    fn from_millis(lock_timeout: i64, statement_timeout: i64) -> Option<Self> {
        [
            ("lock_timeout", lock_timeout),
            ("statement_timeout", statement_timeout),
        ]
        .into_iter()
        .filter_map(|(setting, millis)| {
            let millis = u64::try_from(millis).ok().filter(|&millis| millis > 0)?;
            Some(Self {
                setting,
                timeout: Duration::from_millis(millis),
            })
        })
        .min_by_key(|limit| limit.timeout)
    }
}

/// The sessions that hold [`MIGRATION_LOCK`], as [`MIGRATION_LOCK_HOLDERS`]
/// names them, for an error: each one's pid, `application_name` and
/// `backend_start`. If they cannot be read, why.
async fn migration_lock_holders(connection: &mut PgConnection) -> String {
    let holders =
        sqlx::query_as::<_, (i32, Option<String>, Option<PgTimestamp>)>(MIGRATION_LOCK_HOLDERS)
            .fetch_all(connection)
            .await;
    let holders = match holders {
        Ok(holders) => holders,
        Err(error) => {
            return format!(
                "the session that holds the migrations' lock could not be read: {error}"
            );
        }
    };
    let named: Vec<String> = holders
        .into_iter()
        .map(|(pid, application_name, backend_start)| {
            let backend_start = backend_start.map_or_else(
                || "unknown".to_owned(),
                |at| Timestamp::from(at).to_string(),
            );
            // Quoted, so that an empty name shows, and a newline in one
            // cannot start a line of its own.
            let application_name = application_name.unwrap_or_default();
            format!(
                "pid {pid} (application_name {application_name:?}, backend_start {backend_start})"
            )
        })
        .collect();
    match named.as_slice() {
        [] => "no session holds the migrations' lock now".to_owned(),
        [holder] => format!("{holder} holds the migrations' lock"),
        holders => format!("{} hold the migrations' lock", holders.join(" and ")),
    }
}

/// One of a module's migrations, as [`migration_status`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationStatus {
    pub version: i64,
    /// What it does, from its file's name. `None` where this build lacks it.
    pub description: Option<String>,
    pub state: MigrationState,
}

/// Where a migration stands, between this build and a module's history. It
/// displays as `migrations` prints it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationState {
    /// The history holds it, as this build has it.
    Applied,
    /// The history lacks it: [`migrate`] would apply it.
    Pending,
    /// The history holds it with another checksum: it was edited after it
    /// ran.
    Changed,
    /// The history holds it and this build lacks it, as the build before an
    /// upgrade does.
    NotInThisBuild,
    /// The history marks it as failed. sqlx looks for the lowest version so
    /// marked, and so does this: another shows once that one is repaired.
    /// sqlx never marks one itself, so someone, or something else, did.
    Failed,
}

impl MigrationState {
    /// Whether [`migrate`] fails on it, rather than bring the module's
    /// tables to this build's.
    pub fn stops_migrate(self) -> bool {
        match self {
            Self::Applied | Self::Pending => false,
            Self::Changed | Self::NotInThisBuild | Self::Failed => true,
        }
    }
}

impl fmt::Display for MigrationState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Applied => "applied",
            Self::Pending => "pending",
            Self::Changed => "changed",
            Self::NotInThisBuild => "not in this build",
            Self::Failed => "failed",
        })
    }
}

/// Each migration that `migrator` has or that the module's history holds,
/// oldest first, and where it stands. `table` is the history's name in the
/// database, `<module>._sqlx_migrations`, from code and never from input:
/// sqlx writes it into its queries. Where that table, or its schema, does
/// not exist, every migration is pending.
///
/// It only reads, and takes no lock: while another process migrates, it
/// shows what that one has committed so far. So it never calls what
/// `Migrator::run` starts with, which creates the schema and the table.
pub async fn migration_status(
    pool: &PgPool,
    migrator: &Migrator,
    table: &str,
) -> Result<Vec<MigrationStatus>, MigrateError> {
    let mut connection = pool.acquire().await?;
    let recorded = sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
        .bind(table)
        .fetch_one(&mut *connection)
        .await?;
    let (failed, history) = if recorded {
        (
            connection.dirty_version(table).await?,
            connection.list_applied_migrations(table).await?,
        )
    } else {
        (None, Vec::new())
    };

    let mut history: BTreeMap<_, _> = history
        .into_iter()
        .map(|migration| (migration.version, migration.checksum))
        .collect();
    let mut statuses: Vec<MigrationStatus> = migrator
        .iter()
        // The half of a reversible migration that `migrate` never runs.
        .filter(|migration| !migration.migration_type.is_down_migration())
        .map(|migration| MigrationStatus {
            version: migration.version,
            description: Some(migration.description.to_string()),
            state: match history.remove(&migration.version) {
                None => MigrationState::Pending,
                Some(checksum) if checksum == migration.checksum => MigrationState::Applied,
                Some(_) => MigrationState::Changed,
            },
        })
        .collect();
    statuses.extend(history.into_keys().map(|version| MigrationStatus {
        version,
        description: None,
        state: MigrationState::NotInThisBuild,
    }));
    statuses.sort_by_key(|migration| migration.version);
    for migration in &mut statuses {
        if Some(migration.version) == failed {
            migration.state = MigrationState::Failed;
        }
    }
    Ok(statuses)
}

/// Whether a migration of `module` has ever run to its end on this database:
/// whether anything was ever written in the module's history,
/// `<module>._sqlx_migrations`. [`migrate`] makes the history before it runs
/// the first migration, and writes in it once that one has run, so the
/// history of a module whose first migration failed is there, and takes no
/// room. Postgres says how much it takes to a login that may use nothing in
/// the module's schema, too, which could not read it.
pub async fn has_migrated(pool: &PgPool, module: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT FROM pg_catalog.pg_class AS history
             JOIN pg_catalog.pg_namespace AS schema ON schema.oid = history.relnamespace
             WHERE schema.nspname = $1 AND history.relname = '_sqlx_migrations'
                 AND pg_catalog.pg_relation_size(history.oid) > 0
         )",
    )
    .bind(module)
    .fetch_one(pool)
    .await
}

/// A cheap round trip, used by the readiness probe.
pub async fn ping(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1").execute(pool).await.map(drop)
}

/// A [`Timestamp`] as a `timestamptz` column holds it (ADR 0058). Bind
/// `PgTimestamp::from(at)`; read a column into
/// `#[sqlx(try_from = "PgTimestamp")] at: Timestamp`, or into
/// `Option<PgTimestamp>` where it may be null.
///
/// It writes and reads what chrono's `DateTime<Utc>` did:
/// - Postgres keeps whole microseconds since 2000-01-01, so a bind cuts the
///   rest of the fraction toward that date, as chrono's did. Code that
///   compares what it wrote with what it reads cuts first, with
///   `trunc_subsecs(6)`.
/// - A stored time past the years ±9999 that [`Timestamp`] holds, but in
///   those that chrono could, such as one that saturated at chrono's latest
///   instant, reads as [`Timestamp::MAX`] or [`Timestamp::MIN`]. One past
///   those, `infinity` included, is refused, as chrono refused it.
/// - Postgres holds no time before 4714-11-24T00:00:00Z BC, and refuses one
///   bound to a query with "timestamp out of range", which the caller would
///   answer as an internal error. A query that compares a column with a time
///   that a request sent, which may be as early as [`Timestamp::MIN`], the
///   year -9999, asks [`PgTimestamp::holds`] first: no row holds a time
///   that it does not.
/// - A prepared query reads it in binary. Over the simple query protocol
///   (`sqlx::raw_sql`), Postgres sends text, in the session's time zone,
///   which is UTC unless the session sets another. It writes a year before
///   1 with `BC`, and one past 9999 with five digits: both are refused, as
///   chrono refused them, so read such a time with a prepared query. Only
///   an offset with seconds, which Postgres writes for a place's local mean
///   time, before standard time, reads where chrono refused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PgTimestamp(pub Timestamp);

/// 2000-01-01T00:00:00Z, from which Postgres counts, in microseconds since
/// 1970.
const POSTGRES_EPOCH_MICROS: i128 = 946_684_800_000_000;

/// The earliest instant that Postgres holds, 4714-11-24T00:00:00Z BC, in
/// the microseconds since 2000-01-01 that it stores: its `MIN_TIMESTAMP`.
const POSTGRES_EARLIEST: i64 = -211_813_488_000_000_000;

impl PgTimestamp {
    /// Whether Postgres holds `at`, as it is bound: every time from
    /// 4714-11-24T00:00:00Z BC on. [`Timestamp`] holds earlier ones, back to
    /// the year -9999, and Postgres refuses those.
    pub fn holds(at: Timestamp) -> bool {
        Self(at).to_postgres() >= POSTGRES_EARLIEST
    }

    /// The microseconds since 2000-01-01 that Postgres stores, the rest of
    /// the fraction cut toward that date.
    fn to_postgres(self) -> i64 {
        let nanos = i128::from(self.0.timestamp()) * 1_000_000_000
            + i128::from(self.0.timestamp_subsec_nanos());
        i64::try_from((nanos - POSTGRES_EPOCH_MICROS * 1_000) / 1_000)
            .expect("the years ±9999 hold fewer microseconds than an i64")
    }

    /// The instant `micros` microseconds after 2000-01-01, or `None` past
    /// the years chrono could hold.
    fn from_postgres(micros: i64) -> Option<Self> {
        let micros = i128::from(micros) + POSTGRES_EPOCH_MICROS;
        let seconds = i64::try_from(micros.div_euclid(1_000_000)).ok()?;
        let nanos = u32::try_from(micros.rem_euclid(1_000_000) * 1_000).ok()?;
        Self::from_unix(seconds, nanos)
    }

    /// The instant `seconds` and `nanos` after 1970. Past the years
    /// [`Timestamp`] holds, but in those chrono could, it is the nearer of
    /// [`Timestamp::MIN`] and [`Timestamp::MAX`], and past those `None`.
    fn from_unix(seconds: i64, nanos: u32) -> Option<Self> {
        Timestamp::from_timestamp(seconds, nanos)
            .or_else(|| Timestamp::from_timestamp_clamped(seconds))
            .map(Self)
    }
}

impl From<Timestamp> for PgTimestamp {
    fn from(at: Timestamp) -> Self {
        Self(at)
    }
}

impl From<PgTimestamp> for Timestamp {
    fn from(at: PgTimestamp) -> Self {
        at.0
    }
}

impl Type<Postgres> for PgTimestamp {
    fn type_info() -> PgTypeInfo {
        <OffsetDateTime as Type<Postgres>>::type_info()
    }
}

impl Encode<'_, Postgres> for PgTimestamp {
    fn encode_by_ref(&self, buf: &mut PgArgumentBuffer) -> Result<IsNull, BoxDynError> {
        Encode::<Postgres>::encode(self.to_postgres(), buf)
    }

    fn size_hint(&self) -> usize {
        mem::size_of::<i64>()
    }
}

impl<'r> Decode<'r, Postgres> for PgTimestamp {
    fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
        match value.format() {
            PgValueFormat::Binary => {
                let micros = <i64 as Decode<Postgres>>::decode(value)?;
                Self::from_postgres(micros).ok_or_else(|| {
                    format!("the timestamptz {micros} µs after 2000-01-01 is out of range").into()
                })
            }
            PgValueFormat::Text => {
                // `2026-12-09 15:18:11.1+05:30`, in the session's time zone:
                // the fraction only when it is not zero, and the offset's
                // minutes and seconds only when they are not. A time that
                // the offset moves past the year 9999 reads as binary does.
                let text = value.as_str()?;
                let at = OffsetDateTime::parse(
                    text,
                    format_description!(
                        version = 2,
                        "[year]-[month]-[day] [hour]:[minute]:[second][optional [.[subsecond]]][offset_hour sign:mandatory][optional [:[offset_minute][optional [:[offset_second]]]]]"
                    ),
                )?;
                Self::from_unix(at.unix_timestamp(), at.nanosecond())
                    .ok_or_else(|| format!("the timestamptz {text} is out of range").into())
            }
        }
    }
}

/// Ends a query with the page that `page` asks for, in a list ordered by a
/// time column, newest first, then an id column ([`TimeAndId`]):
/// - the condition that starts the page next to its cursor, joined to the
///   query's own `WHERE` with `AND` when it is `filtered`;
/// - the order: descending forward, toward older rows, and ascending
///   backward, toward newer ones;
/// - the limit, one row more than the page holds.
///
/// The adapter then gives the rows to [`PageRequest::page`]. An index on
/// the filter's columns, then the time and the id, lets Postgres seek to
/// the cursor: `CREATE INDEX … ON orders (customer_id, placed_at, id)`.
///
/// A cursor is only a position, which a client may have made up, and its
/// time may be one that Postgres does not hold ([`PgTimestamp::holds`]), and
/// would refuse, from before 4714 BC. Every row is newer than that one, so
/// it is not bound: the page after it is empty, and the page before it holds
/// the oldest rows, as [`PageRequest::read`] gives them in memory.
///
/// The column names go into the SQL as they are written, so they are
/// `'static`: names from code, never from a request. The cursor's values
/// are bound.
pub fn push_page(
    query: &mut QueryBuilder<Postgres>,
    page: &PageRequest,
    (time, id): (&'static str, &'static str),
    filtered: bool,
) -> Result<(), AppError> {
    let (operator, order) = match page.direction() {
        Direction::Forward => ("<", "DESC"),
        Direction::Backward => (">", "ASC"),
    };
    if let Some(position) = page.position::<TimeAndId>()? {
        query.push(if filtered { " AND " } else { " WHERE " });
        if PgTimestamp::holds(position.time) {
            query
                .push(format_args!("({time}, {id}) {operator} ("))
                .push_bind(PgTimestamp::from(position.time))
                .push(", ")
                .push_bind(position.id)
                .push(")");
        } else {
            // Every row is newer than the cursor. So going forward, toward
            // older rows, none is past it; going backward, each one is.
            query.push(match page.direction() {
                Direction::Forward => "FALSE",
                Direction::Backward => "TRUE",
            });
        }
    }
    query
        .push(format_args!(
            " ORDER BY {time} {order}, {id} {order} LIMIT "
        ))
        .push_bind(i64::from(page.fetch()));
    Ok(())
}

/// Adds to a query the condition that the text column `column` is `text`,
/// which a caller may have sent: one that narrows a list, say.
///
/// Postgres holds no NUL in a text, and refuses a query that binds one. No
/// row has such a text, so it is not bound: the condition is false.
///
/// `column` goes into the SQL as it is written, so it is `'static`: a name
/// from code, never from a request.
pub fn push_equals(query: &mut QueryBuilder<Postgres>, column: &'static str, text: &str) {
    if text.contains('\0') {
        query.push("FALSE");
    } else {
        query
            .push(format_args!("{column} = "))
            .push_bind(text.to_owned());
    }
}

/// The columns of a module's table of changes, `<module>.changes`, which
/// each module that records changes creates alike (ADR 0041).
const CHANGE_COLUMNS: &str =
    "id, changed_at, actor_kind, actor_id, action, resource, related, principal_id";

/// Saves `change` in `table`, a module's table of changes, on `conn`: the
/// transaction of the write it records, so that both commit or neither
/// does. `table` is a name from code, such as `access.changes`, never from
/// a request.
pub async fn record_change(
    conn: &mut PgConnection,
    table: &'static str,
    change: &Change,
) -> Result<(), AppError> {
    record_change_in(conn, table, change)
        .await
        .map_err(AppError::internal)
}

/// As [`record_change`], where `table` was put together from names in code.
pub(crate) async fn record_change_in(
    conn: &mut PgConnection,
    table: &str,
    change: &Change,
) -> Result<(), sqlx::Error> {
    let mut query =
        // ast-grep-ignore: no-formatted-sql (`table` is a name from code)
        QueryBuilder::<Postgres>::new(format!("INSERT INTO {table} ({CHANGE_COLUMNS}) VALUES ("));
    query
        .separated(", ")
        .push_bind(change.id)
        .push_bind(PgTimestamp::from(change.at))
        .push_bind(change.by.kind())
        .push_bind(change.by.id())
        .push_bind(change.action.as_str())
        .push_bind(change.resource.as_str())
        .push_bind(change.related.as_deref())
        .push_bind(change.principal);
    query.push(")");
    query.build().execute(conn).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct ChangeRow {
    id: Uuid,
    #[sqlx(try_from = "PgTimestamp")]
    changed_at: Timestamp,
    actor_kind: String,
    actor_id: Option<Uuid>,
    action: String,
    resource: String,
    related: Option<String>,
    principal_id: Option<Uuid>,
}

impl ChangeRow {
    fn into_change(self) -> Result<Change, AppError> {
        let by = Author::from_parts(&self.actor_kind, self.actor_id).ok_or_else(|| {
            AppError::internal(format!(
                "the change {} has the actor kind {:?} with the id {:?}",
                self.id, self.actor_kind, self.actor_id
            ))
        })?;
        Ok(Change {
            id: self.id,
            at: self.changed_at,
            by,
            action: self.action,
            resource: self.resource,
            related: self.related,
            principal: self.principal_id,
        })
    }
}

/// The changes in `table` that `filter` lists, the newest first, a page at
/// a time. Each filter has its index: `(actor_id, changed_at, id)`, and so
/// on; a resource is looked for in `resource` and in `related`.
pub async fn list_changes(
    connections: Connections<'_>,
    table: &'static str,
    filter: &ChangeFilter,
    page: &PageRequest,
) -> Result<Page<Change>, AppError> {
    list_changes_in(connections, table, None, filter, page).await
}

/// As [`list_changes`], where `table` was put together from names in code,
/// and of one `action` alone, if it is given.
pub(crate) async fn list_changes_in(
    connections: Connections<'_>,
    table: &str,
    action: Option<&str>,
    filter: &ChangeFilter,
    page: &PageRequest,
) -> Result<Page<Change>, AppError> {
    // ast-grep-ignore: no-formatted-sql (`table` is a name from code)
    let mut query = QueryBuilder::<Postgres>::new(format!("SELECT {CHANGE_COLUMNS} FROM {table}"));
    let mut filtered = false;
    let mut and = |query: &mut QueryBuilder<Postgres>| {
        query.push(if filtered { " AND " } else { " WHERE " });
        filtered = true;
    };
    if let Some(action) = action {
        and(&mut query);
        query.push("action = ").push_bind(action.to_owned());
    }
    if let Some(actor) = filter.actor {
        and(&mut query);
        query.push("actor_id = ").push_bind(actor);
    }
    if let Some(principal) = filter.principal {
        and(&mut query);
        query.push("principal_id = ").push_bind(principal);
    }
    if let Some(resource) = &filter.resource {
        and(&mut query);
        query.push("(");
        push_equals(&mut query, "resource", resource);
        query.push(" OR ");
        push_equals(&mut query, "related", resource);
        query.push(")");
    }
    push_page(&mut query, page, ("changed_at", "id"), filtered)?;
    let rows = query
        .build_query_as::<ChangeRow>()
        .fetch_all(connections)
        .await
        .map_err(AppError::internal)?;
    page.try_page(rows, ChangeRow::into_change, Change::sort_key)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use async_trait::async_trait;
    use kernel::CursorKey as _;
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };
    use tracing_subscriber::layer::SubscriberExt as _;
    use uuid::Uuid;

    use crate::testing::pooler::{
        GIVES_UP, GONE, LIMITED, Lend, NO_ROW, NO_TEXT, NONE_LEFT, Names, OTHERS, SERIALIZABLE,
        TAKES_A_VALUE, USED, pooler,
    };

    use super::*;
    use crate::cache::MemoryCache;

    const ADA: Uuid = Uuid::from_u128(1);
    const GRACE: Uuid = Uuid::from_u128(2);

    /// The host of the database `pool` connects to.
    fn host(connections: Connections<'_>) -> String {
        connections.pool().connect_options().get_host().to_owned()
    }

    /// A cache that keeps entries in memory, and fails every command while
    /// it is `down`, as a server that does not answer does, or only the
    /// writes while it is `full`, as a server out of memory does.
    #[derive(Default)]
    struct Flaky {
        down: AtomicBool,
        full: AtomicBool,
        entries: MemoryCache,
    }

    impl Flaky {
        fn check(&self, writes: bool) -> Result<(), AppError> {
            if self.down.load(Ordering::Relaxed) {
                Err(AppError::internal(
                    "the cache at TEST_CACHE_URL failed: down",
                ))
            } else if writes && self.full.load(Ordering::Relaxed) {
                Err(AppError::internal(
                    "the cache at TEST_CACHE_URL refused the command: OOM",
                ))
            } else {
                Ok(())
            }
        }
    }

    #[async_trait]
    impl Cache for Flaky {
        async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, AppError> {
            self.check(false)?;
            self.entries.get(key).await
        }

        async fn set(&self, key: &str, value: &[u8], ttl: Duration) -> Result<(), AppError> {
            self.check(true)?;
            self.entries.set(key, value, ttl).await
        }

        async fn delete(&self, key: &str) -> Result<(), AppError> {
            self.check(true)?;
            self.entries.delete(key).await
        }
    }

    /// What a module of this crate logs at `INFO` and above, in a future
    /// that has it as its subscriber, or in the tasks that it spawns with
    /// that subscriber: each event's level and fields. By default, what
    /// `platform::database` logs.
    #[derive(Clone)]
    pub(crate) struct Logged {
        target: &'static str,
        lines: Arc<Mutex<Vec<String>>>,
    }

    impl Default for Logged {
        fn default() -> Self {
            Self::of("platform::database")
        }
    }

    impl Logged {
        /// What the module at `target` logs, and every module whose target
        /// starts so: `sqlx` takes each of sqlx's crates.
        pub(crate) fn of(target: &'static str) -> Self {
            Self {
                target,
                lines: Arc::default(),
            }
        }

        /// What was logged since the last call.
        pub(crate) fn take(&self) -> Vec<String> {
            mem::take(&mut *self.lines.lock().expect("no test panicked holding it"))
        }
    }

    /// An event's fields, one after the other.
    #[derive(Default)]
    struct Fields(String);

    impl tracing::field::Visit for Fields {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
            self.0 += &format!(" {field}={value:?}");
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Logged {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let metadata = event.metadata();
            if metadata.target().starts_with(self.target)
                && *metadata.level() <= tracing::Level::INFO
            {
                let mut fields = Fields::default();
                event.record(&mut fields);
                self.lines
                    .lock()
                    .expect("no test panicked holding it")
                    .push(format!("{}{}", metadata.level(), fields.0));
            }
        }
    }

    #[tokio::test]
    async fn reads_go_to_the_writer_within_reading_from_writer_alone() {
        let pool = |host: &str| {
            PgPoolOptions::new()
                .connect_lazy(&format!("postgres://{host}/app"))
                .unwrap()
        };
        let database = Database::new(pool("writer"), pool("replica"));

        assert_eq!(host(database.reader()), "replica");
        let within = reading_from_writer(async {
            let reader = host(database.reader());
            let spawned = tokio::spawn({
                let database = database.clone();
                async move { host(database.reader()) }
            });
            (reader, spawned.await.unwrap())
        })
        .await;
        assert_eq!(
            within,
            ("writer".to_owned(), "replica".to_owned()),
            "within, but not in a task it spawns"
        );
        assert_eq!(host(database.reader()), "replica", "and after");
        assert_eq!(host(database.writer()), "writer");
    }

    #[tokio::test]
    async fn a_callers_window_opens_when_they_write_and_closes_after_it() {
        let window = Duration::from_millis(200);
        let windows = ReadYourWrites::new(Arc::new(MemoryCache::default()), window);
        assert!(
            !windows.must_read_writer(ADA).await,
            "not before they write"
        );

        windows.wrote(ADA).await;

        assert!(windows.must_read_writer(ADA).await);
        assert!(
            !windows.must_read_writer(GRACE).await,
            "another caller's reads still go to the replicas"
        );
        tokio::time::sleep(window + Duration::from_millis(100)).await;
        assert!(
            !windows.must_read_writer(ADA).await,
            "the window has closed"
        );
    }

    #[tokio::test]
    async fn windows_are_kept_under_their_callers_ids_in_their_own_namespace() {
        let cache = Arc::new(MemoryCache::default());
        let windows = ReadYourWrites::new(cache.clone(), Duration::from_secs(60));

        windows.wrote(ADA).await;

        let key = format!("read-your-writes:{ADA}");
        assert!(cache.get(&key).await.unwrap().is_some(), "{key}");
    }

    /// Checks that `logged` holds one line for each of `expected`: its
    /// level, and words of its message or its error.
    fn assert_logged(logged: &Logged, expected: &[(&str, &[&str])]) {
        let lines = logged.take();
        assert_eq!(lines.len(), expected.len(), "{lines:#?}");
        for (line, (level, words)) in lines.iter().zip(expected) {
            assert!(line.starts_with(level), "{level}: {line}");
            for word in *words {
                assert!(line.contains(word), "{word}: {line}");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn while_the_cache_fails_every_callers_reads_go_to_the_writer() {
        let cache = Arc::new(Flaky::default());
        let windows = ReadYourWrites::new(cache.clone(), Duration::from_secs(60));
        let logged = Logged::default();

        async {
            cache.down.store(true, Ordering::Relaxed);
            for caller in [ADA, GRACE, ADA] {
                assert!(windows.must_read_writer(caller).await, "{caller}");
            }
            // Lost: the cache is down.
            windows.wrote(ADA).await;
            windows.wrote(GRACE).await;
            assert_logged(
                &logged,
                &[
                    ("WARN", &["cannot be read", "TEST_CACHE_URL failed: down"]),
                    ("WARN", &["cannot be opened", "TEST_CACHE_URL failed: down"]),
                ],
            );

            cache.down.store(false, Ordering::Relaxed);
            tokio::time::advance(Failing::QUIET).await;
            assert!(!windows.must_read_writer(ADA).await, "her window was lost");
            assert_logged(&logged, &[("INFO", &["can be read again"])]);
            windows.wrote(ADA).await;
            assert!(windows.must_read_writer(ADA).await);
            assert_logged(&logged, &[("INFO", &["are opened again"])]);
        }
        .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_cache_that_refuses_windows_but_answers_reads_is_logged_once() {
        let cache = Arc::new(Flaky::default());
        let windows = ReadYourWrites::new(cache.clone(), Duration::from_secs(60));
        let logged = Logged::default();

        async {
            cache.full.store(true, Ordering::Relaxed);
            for _ in 0..3 {
                windows.wrote(ADA).await;
                assert!(!windows.must_read_writer(ADA).await, "her window was lost");
            }
            assert_logged(
                &logged,
                &[("WARN", &["cannot be opened", "refused the command: OOM"])],
            );

            cache.full.store(false, Ordering::Relaxed);
            tokio::time::advance(Failing::QUIET).await;
            windows.wrote(ADA).await;
            assert!(windows.must_read_writer(ADA).await);
            assert_logged(&logged, &[("INFO", &["are opened again"])]);
        }
        .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
        .await;
    }

    /// As one that is asked for more than it keeps up with does. Otherwise
    /// each turn would be logged, as often as requests make one.
    #[tokio::test(start_paused = true)]
    async fn a_cache_that_fails_by_turns_is_logged_as_that_starts_and_once_it_is_over() {
        let cache = Arc::new(Flaky::default());
        let windows = ReadYourWrites::new(cache.clone(), Duration::from_secs(60));
        let logged = Logged::default();
        let ask = async || {
            windows.wrote(ADA).await;
            windows.must_read_writer(ADA).await;
        };

        async {
            for turn in 0..100 {
                cache.down.store(turn % 2 == 0, Ordering::Relaxed);
                ask().await;
                tokio::time::advance(Duration::from_millis(100)).await;
            }
            assert_logged(
                &logged,
                &[
                    ("WARN", &["cannot be opened"]),
                    ("WARN", &["cannot be read"]),
                ],
            );

            // The last failure was 200 ms ago.
            let almost = Failing::QUIET - Duration::from_millis(201);
            tokio::time::advance(almost).await;
            ask().await;
            assert_logged(&logged, &[]);
            tokio::time::advance(Duration::from_millis(1)).await;
            ask().await;
            assert_logged(
                &logged,
                &[
                    ("INFO", &["are opened again"]),
                    ("INFO", &["can be read again"]),
                ],
            );
        }
        .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
        .await;
    }

    #[tokio::test]
    async fn a_connection_starts_with_only_what_a_pooler_takes() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let url = format!("postgres://bento@{address}/app?sslmode=disable");
        let pool = pool(&url, NonZeroU32::MIN, 0).unwrap();
        let connecting = tokio::spawn(async move { pool.acquire().await.map(drop) });

        // The first message: its length, itself included, the protocol's
        // version, then each parameter's name and value. A zero ends each
        // of these, and the list.
        let (mut connection, _) = server.accept().await.unwrap();
        let length = connection.read_u32().await.unwrap();
        assert_eq!(connection.read_u32().await.unwrap(), 0x0003_0000);
        let mut parameters = vec![0; usize::try_from(length).unwrap() - 8];
        connection.read_exact(&mut parameters).await.unwrap();
        connecting.abort();
        let words: Vec<&str> = str::from_utf8(&parameters)
            .unwrap()
            .split_terminator('\0')
            .collect();
        let mut names: Vec<&str> = words.as_chunks().0.iter().map(|[name, _]| *name).collect();
        names.sort_unstable();

        // PgBouncer keeps track of these, and refuses a connection that
        // sets another, such as extra_float_digits, unless
        // `ignore_startup_parameters` names it: check a new one there.
        assert_eq!(
            names,
            [
                "DateStyle",
                "TimeZone",
                "client_encoding",
                "database",
                "user"
            ]
        );
    }

    /// sqlx's own minimum stays 0, so that no task of sqlx's holds a place
    /// of the pool while Postgres refuses connections; a pool that keeps a
    /// minimum closes none for being idle; and none closes all those that
    /// have lived their time at once (ADR 0136).
    #[tokio::test]
    async fn sqlx_opens_no_connection_by_itself_and_a_kept_pool_closes_none_for_being_idle() {
        let size = NonZeroU32::new(4).unwrap();
        let url = "postgres://bento@localhost/app";
        let lazy = pool(url, size, 0).unwrap();
        let kept = pool(url, size, 3).unwrap();

        for pool in [&lazy, &kept] {
            let options = pool.options();
            assert_eq!(options.get_min_connections(), 0);
            assert_eq!(options.get_max_lifetime(), None, "its own: `Retiring`");
            assert!(options.get_test_before_acquire());
        }
        assert_eq!(
            lazy.options().get_idle_timeout(),
            Some(Duration::from_secs(10 * 60))
        );
        assert_eq!(kept.options().get_idle_timeout(), None);
        assert_eq!((lazy.size(), kept.size()), (0, 0), "neither opens one");
    }

    /// Connections opened together, as a pool that keeps a minimum opens
    /// them, reach their lifetime together: the pool closes one of them,
    /// then none until `apart` has passed, so that each is replaced before
    /// the next is closed (ADR 0136).
    #[tokio::test]
    async fn a_pool_closes_its_connections_that_have_lived_their_time_one_at_a_time() {
        tokio::time::pause();
        let (lifetime, apart) = (Duration::from_secs(60), Duration::from_secs(5));
        let retiring = Retiring::new(lifetime, apart);
        let lived = lifetime + Duration::from_millis(1);

        let young = retiring.retires(lifetime - Duration::from_millis(1));
        let first = retiring.retires(lived);
        let second = retiring.retires(lived);
        tokio::time::advance(apart - Duration::from_millis(1)).await;
        let too_soon = retiring.retires(lived);
        tokio::time::advance(Duration::from_millis(1)).await;
        let then = retiring.retires(lived);

        assert_eq!(
            (young, first, second, too_soon, then),
            (false, true, false, false, true)
        );
    }

    #[tokio::test]
    async fn a_server_off_this_machine_must_prove_who_it_is_unless_something_says_otherwise() {
        // Read as `pool` does, with these variables set.
        let must = |url: &str, variables: &[(&str, &str)]| {
            let options = PgConnectOptions::from_str(url).expect(url);
            must_prove_who_it_is(url, &options, |name| {
                let mut set = variables.iter();
                set.find(|(set, _)| *set == name)
                    .map(|(_, value)| (*value).to_owned())
            })
        };

        for url in [
            "postgres://db.example.com/app",
            "postgres://postgres/app",
            "postgres://10.0.0.5/app",
            "postgres://[fd00::5]/app",
            "postgres://db.example.com/app?sslrootcert=ca.pem",
            // Another host, or another address, than the URL begins with.
            "postgres://localhost/app?host=db.example.com",
            "postgres://localhost/app?hostaddr=10.0.0.5",
            "postgres://localhost/app?hostaddr=127.0.0.1&hostaddr=10.0.0.5",
            // The end of a tunnel, which the server is not.
            "postgres://db.example.com/app?hostaddr=127.0.0.1",
        ] {
            assert!(must(url, &[]), "{url}");
        }
        for url in [
            "postgres://localhost/app",
            "postgres://127.0.0.1/app",
            "postgres://[::1]/app",
            "postgres://localhost/app?hostaddr=127.0.0.1",
            "postgres://%2Fvar%2Frun%2Fpostgresql/app",
            "postgres://db.example.com/app?host=/var/run/postgresql",
        ] {
            assert!(!must(url, &[]), "{url} is this machine");
        }
        for mode in ["disable", "prefer", "require", "verify-ca", "verify-full"] {
            for name in ["sslmode", "ssl-mode"] {
                let url = format!("postgres://db.example.com/app?{name}={mode}");
                assert!(!must(&url, &[]), "{url} says how");
            }
        }

        // The environment, as sqlx reads it.
        let elsewhere = "postgres://db.example.com/app";
        assert!(!must(elsewhere, &[("PGSSLMODE", "disable")]));
        assert!(must(elsewhere, &[("PGSSLMODE", "verify_full")]), "no mode");
        let here = "postgres://localhost/app";
        assert!(must(here, &[("PGHOSTADDR", "10.0.0.5")]));
        assert!(!must(here, &[("PGHOSTADDR", "")]), "no address");
        let named_twice = "postgres://localhost/app?hostaddr=10.0.0.5";
        assert!(must(named_twice, &[("PGHOSTADDR", "127.0.0.1")]));
        let socket = PgConnectOptions::new().host("/var/run/postgresql");
        assert!(!must_prove_who_it_is("postgres:///app", &socket, |_| None));

        // What the pool then goes by.
        let mode = |url: &str| {
            let pool = pool(url, NonZeroU32::MIN, 0).expect(url);
            pool.connect_options().get_ssl_mode()
        };
        assert!(matches!(mode(elsewhere), PgSslMode::VerifyFull));
        assert!(matches!(mode(here), PgSslMode::Prefer));
        assert!(matches!(
            mode("postgres://db.example.com/app?sslmode=require"),
            PgSslMode::Require
        ));
    }

    /// How connecting to a server on another machine fails when it answers
    /// the request for TLS with `answer`, and what it is sent after that.
    async fn answered_with(answer: &[u8]) -> (sqlx::Error, Vec<u8>) {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        // `hostaddr` stands in for a name server that names this machine.
        let url = format!("postgres://bento:password@db.example.com:{port}/app?hostaddr=127.0.0.1");
        let pool = pool(&url, NonZeroU32::MIN, 0).unwrap();
        let connecting = tokio::spawn(async move { pool.acquire().await.map(drop) });

        let (mut connection, _) = server.accept().await.unwrap();
        let mut asked = [0; 8];
        connection.read_exact(&mut asked).await.unwrap();
        assert_eq!(asked, [0, 0, 0, 8, 4, 210, 22, 47], "an SSLRequest");
        connection.write_all(answer).await.unwrap();

        let mut sent = Vec::new();
        connection.read_to_end(&mut sent).await.unwrap();
        (connecting.await.unwrap().expect_err("no proof"), sent)
    }

    #[tokio::test]
    async fn a_server_that_offers_no_tls_is_sent_nothing() {
        let (err, sent) = answered_with(b"N").await;

        assert!(sent.is_empty(), "{sent:?}");
        assert!(failed_over_tls(&err), "{err}");
    }

    #[tokio::test]
    async fn a_server_whose_tls_fails_is_told_neither_user_nor_password() {
        let (err, sent) = answered_with(b"S, but no TLS").await;

        // The handshake began, and names the server that it asks for.
        let sent = String::from_utf8_lossy(&sent);
        assert!(sent.contains("db.example.com"), "{sent}");
        for secret in ["bento", "password"] {
            assert!(!sent.contains(secret), "{sent}");
        }
        assert!(failed_over_tls(&err), "{err}");
    }

    #[tokio::test]
    async fn a_url_that_leaves_statements_unnamed_is_refused() {
        let pool = |query: &str| pool(&format!("postgres://db/app{query}"), NonZeroU32::MIN, 0);

        for query in [
            "?statement-cache-capacity=0",
            "?sslmode=require&statement-cache-capacity=00",
        ] {
            let err = pool(query).expect_err(query).to_string();

            assert!(err.contains("statement-cache-capacity=0"), "{err}");
        }
        for query in ["", "?statement-cache-capacity=1", "?application_name=0"] {
            assert!(pool(query).is_ok(), "{query}");
        }
    }

    #[tokio::test]
    async fn how_a_pooler_lends_its_connections_shows() {
        let one_each: Lend = |client, _| client;
        let one_for_all: Lend = |_, _| 0;
        let in_turn: Lend = |_, trip| trip % 2;
        // Only the second client gets one that someone else had before.
        let used: Lend = |client, _| if client == 1 { USED } else { client };
        // The first client gets such a one, and it is the last one left.
        let last_one: Lend = |client, _| if client == 0 { USED } else { NONE_LEFT };
        // Only the second client and the third reach the same one.
        let shared: Lend = |client, _| if client == 2 { 1 } else { client };
        // Only the last two clients reach the same one of eight poolers.
        let of_eight: Lend = |client, _| client.min(7);
        // The first client, asked again, gets the second's from then on.
        let moves: Lend = |client, trip| if client == 0 && trip > 1 { 1 } else { client };
        // All but the first client reach another pooler.
        let others: Lend = |client, _| if client == 0 { 0 } else { OTHERS + client };
        // All but the first client are gone before they close.
        let gone: Lend = |client, _| if client == 0 { 0 } else { GONE };

        for (lend, names, expected) in [
            (one_each, Names::PassedOn, Lending::Sessions),
            (used, Names::PassedOn, Lending::MixedStatements),
            (last_one, Names::PassedOn, Lending::MixedStatements),
            (one_each, Names::AddedTo, Lending::MixedStatements),
            (one_each, Names::TakenAway, Lending::MixedStatements),
            (one_each, Names::KeptApart, Lending::Transactions),
            (one_for_all, Names::KeptApart, Lending::Transactions),
            (in_turn, Names::KeptApart, Lending::Transactions),
            (gone, Names::KeptApart, Lending::Transactions),
            (others, Names::KeptApart, Lending::MixedStatements),
            (one_for_all, Names::PassedOn, Lending::MixedStatements),
            (in_turn, Names::PassedOn, Lending::MixedStatements),
            (shared, Names::PassedOn, Lending::MixedStatements),
            (of_eight, Names::PassedOn, Lending::MixedStatements),
            (moves, Names::PassedOn, Lending::MixedStatements),
            (moves, Names::Shared, Lending::MixedStatements),
        ] {
            let pool = pool(&pooler(lend, names).await, NonZeroU32::MIN, 0).unwrap();

            let found = lending(&pool).await.unwrap();
            assert_eq!((found.lending, found.isolation), (expected, None));
        }
    }

    /// The first client asks first, in two round trips, and last, in the
    /// 26th. Eight others ask once each.
    #[tokio::test]
    async fn one_answer_at_another_isolation_level_shows() {
        let first: Lend = |client, trip| if trip < 2 { SERIALIZABLE } else { client };
        let last: Lend = |client, trip| if trip == 25 { SERIALIZABLE } else { client };
        let last_visitors: Lend = |client, _| if client == 8 { SERIALIZABLE } else { client };
        for lend in [first, last, last_visitors] {
            let pool = pool(&pooler(lend, Names::KeptApart).await, NonZeroU32::MIN, 0).unwrap();

            let found = lending(&pool).await.unwrap();
            assert_eq!(found.lending, Lending::Transactions);
            assert_eq!(found.isolation.as_deref(), Some("serializable"));
        }

        // That statements mix comes first: it does more harm.
        let one_for_all: Lend = |_, _| SERIALIZABLE;
        let pool = pool(
            &pooler(one_for_all, Names::PassedOn).await,
            NonZeroU32::MIN,
            0,
        )
        .unwrap();
        assert_eq!(lending(&pool).await.unwrap(), Found::MIXED);
    }

    /// The first client asks first and last. Eight others ask once each.
    #[tokio::test]
    async fn one_session_that_waits_for_good_shows() {
        let none: Lend = |_, _| LIMITED;
        let first: Lend = |_, trip| if trip < 2 { 0 } else { LIMITED };
        let last: Lend = |_, trip| if trip == 25 { 0 } else { LIMITED };
        let last_visitor: Lend = |client, _| if client == 8 { 0 } else { LIMITED };
        for (lend, expected) in [
            (none, false),
            (first, true),
            (last, true),
            (last_visitor, true),
        ] {
            let pool = pool(&pooler(lend, Names::KeptApart).await, NonZeroU32::MIN, 0).unwrap();

            let found = lending(&pool).await.unwrap();
            assert_eq!(
                (found.lending, found.waits_for_good),
                (Lending::Transactions, expected)
            );
        }
    }

    /// Each client has a connection of its own, but for one round trip: the
    /// first client takes two for its statement, the second two, the first
    /// one more, and the third two. What that shows is enough: nobody asks
    /// for a tenth.
    #[tokio::test]
    async fn one_round_trip_on_another_connection_shows_that_statements_mix() {
        fn but(trip: usize, on: usize, own: usize, number: usize) -> usize {
            match number {
                0..9 if number == trip => on,
                0..9 => own,
                _ => panic!("asked again"),
            }
        }
        // The second client prepares its statement where the first did.
        let taken: Lend = |client, trip| but(2, 0, client, trip);
        // It runs it there, which runs the first client's.
        let another: Lend = |client, trip| but(3, 0, client, trip);
        // The third client runs the second's.
        let another_visitor: Lend = |client, trip| but(6, 1, client, trip);
        // The second client runs its statement where there is none, so sqlx
        // prepares it again.
        let unknown: Lend = |client, trip| but(3, 9, client, trip);
        // It runs it where someone else's statement has its name, and does
        // not answer as its own would.
        let takes_a_value: Lend = |client, trip| but(3, TAKES_A_VALUE, client, trip);
        let no_row: Lend = |client, trip| but(3, NO_ROW, client, trip);
        let no_text: Lend = |client, trip| but(3, NO_TEXT, client, trip);

        for lend in [
            taken,
            another,
            another_visitor,
            unknown,
            takes_a_value,
            no_row,
            no_text,
        ] {
            let pool = pool(&pooler(lend, Names::PassedOn).await, NonZeroU32::MIN, 0).unwrap();

            assert_eq!(lending(&pool).await.unwrap(), Found::MIXED);
        }
    }

    #[tokio::test]
    async fn a_pooler_with_one_connection_left_does_not_hold_up_the_start() {
        let one_left: Lend = |client, _| if client == 0 { 0 } else { NONE_LEFT };
        let url = pooler(one_left, Names::PassedOn).await;
        let pool = PgPoolOptions::new()
            .acquire_timeout(Duration::from_millis(500))
            .connect_lazy(&url)
            .unwrap();

        let err = lending(&pool).await.unwrap_err().to_string();

        assert!(err.contains("fewer than two left"), "{err}");
    }

    #[tokio::test]
    async fn a_pooler_that_gives_up_on_a_client_does_not_mix_statements() {
        let gives_up: Lend = |_, _| GIVES_UP;
        let pool = pool(
            &pooler(gives_up, Names::KeptApart).await,
            NonZeroU32::MIN,
            0,
        )
        .unwrap();

        let err = lending(&pool).await.unwrap_err().to_string();

        assert!(err.contains("query_wait_timeout"), "{err}");
    }

    fn sql(page: &PageRequest, filtered: bool) -> String {
        let mut query = QueryBuilder::new("SELECT * FROM orders");
        if filtered {
            query.push(" WHERE customer_id = ").push_bind(Uuid::nil());
        }
        push_page(&mut query, page, ("placed_at", "id"), filtered).unwrap();
        query.into_string()
    }

    #[test]
    fn a_text_that_postgres_cannot_hold_is_equal_to_no_row() {
        let sql = |text: &str| {
            let mut query = QueryBuilder::new("SELECT * FROM jobs WHERE ");
            push_equals(&mut query, "kind", text);
            query.into_string()
        };

        assert_eq!(sql(""), "SELECT * FROM jobs WHERE kind = $1");
        assert_eq!(sql("a' OR 'b"), "SELECT * FROM jobs WHERE kind = $1");
        for nul in ["\0", "files:\0", "\0files"] {
            assert_eq!(sql(nul), "SELECT * FROM jobs WHERE FALSE");
        }
    }

    fn at(seconds: i64, nanos: u32) -> Timestamp {
        Timestamp::from_timestamp(seconds, nanos).unwrap()
    }

    #[test]
    fn a_time_is_bound_as_the_microseconds_since_2000_that_chrono_bound() {
        let cases = [
            (at(1_796_809_691, 123_456_789), 850_124_891_123_456),
            // The rest of the fraction is cut toward 2000-01-01.
            (at(946_684_799, 999_999_500), 0),
            (at(946_684_799, 999_999_000), -1),
            (Timestamp::UNIX_EPOCH, -946_684_800_000_000),
            (Timestamp::MAX, 252_455_615_999_999_999),
            (Timestamp::MIN, -378_651_801_600_000_000),
        ];
        for (at, micros) in cases {
            let mut buffer = PgArgumentBuffer::default();
            let bound = PgTimestamp(at).encode_by_ref(&mut buffer);

            assert!(matches!(bound, Ok(IsNull::No)), "{at:?}");
            assert_eq!(buffer.as_slice(), i64::to_be_bytes(micros), "{at:?}");
        }
    }

    #[test]
    fn postgres_holds_every_time_from_4714_bc_on() {
        // 4714-11-24T00:00:00Z BC, the year -4713.
        let earliest = at(-210_866_803_200, 0);

        assert!(PgTimestamp::holds(earliest));
        assert!(PgTimestamp::holds(Timestamp::UNIX_EPOCH));
        assert!(PgTimestamp::holds(Timestamp::MAX));
        // Cut toward 2000-01-01 as it is bound, to the earliest.
        assert!(PgTimestamp::holds(at(-210_866_803_201, 999_999_500)));
        assert!(!PgTimestamp::holds(at(-210_866_803_201, 999_999_000)));
        assert!(!PgTimestamp::holds(Timestamp::MIN));
    }

    #[test]
    fn a_stored_time_reads_as_chrono_read_it() {
        let read = |micros| PgTimestamp::from_postgres(micros).map(Timestamp::from);

        assert_eq!(read(0), Some(at(946_684_800, 0)));
        assert_eq!(
            read(850_124_891_123_456),
            Some(at(1_796_809_691, 123_456_000))
        );
        assert_eq!(read(-1), Some(at(946_684_799, 999_999_000)));
        assert_eq!(read(-946_684_800_000_000), Some(Timestamp::UNIX_EPOCH));
        assert_eq!(
            read(252_455_615_999_999_999),
            Some(at(253_402_300_799, 999_999_000))
        );
        assert_eq!(read(-378_651_801_600_000_000), Some(Timestamp::MIN));
        // Past the years ±9999, in those chrono could hold, up to its
        // latest instant, +262142-12-31T23:59:59.999999Z, and its earliest,
        // -262143-01-01T00:00:00Z.
        assert_eq!(read(252_455_616_000_000_000), Some(Timestamp::MAX));
        assert_eq!(read(8_209_320_191_999_999_999), Some(Timestamp::MAX));
        assert_eq!(read(-378_651_801_600_000_001), Some(Timestamp::MIN));
        assert_eq!(read(-8_335_547_913_600_000_000), Some(Timestamp::MIN));
        // Past those, and `infinity` and `-infinity`, refused.
        assert_eq!(read(8_209_320_192_000_000_000), None);
        assert_eq!(read(-8_335_547_913_600_000_001), None);
        assert_eq!(read(i64::MAX), None);
        assert_eq!(read(i64::MIN), None);
    }

    #[test]
    fn a_time_in_whole_microseconds_reads_back_as_it_was_bound() {
        for at in [
            at(1_796_809_691, 123_456_000),
            at(946_684_799, 999_999_000),
            at(-1, 999_999_000),
            Timestamp::UNIX_EPOCH,
            Timestamp::MIN,
            Timestamp::MAX.trunc_subsecs(6),
        ] {
            let bound = PgTimestamp(at).to_postgres();

            assert_eq!(PgTimestamp::from_postgres(bound), Some(PgTimestamp(at)));
        }
    }

    #[test]
    fn a_page_seeks_past_its_cursor_in_the_direction_it_reads() {
        let epoch = Timestamp::UNIX_EPOCH;
        let cursor = TimeAndId::new(epoch, Uuid::nil()).to_cursor();

        assert_eq!(
            sql(&PageRequest::default(), false),
            "SELECT * FROM orders ORDER BY placed_at DESC, id DESC LIMIT $1"
        );
        assert_eq!(
            sql(&PageRequest::after(cursor.clone(), 5).unwrap(), false),
            "SELECT * FROM orders WHERE (placed_at, id) < ($1, $2) \
             ORDER BY placed_at DESC, id DESC LIMIT $3"
        );
        assert_eq!(
            sql(&PageRequest::before(cursor, 5).unwrap(), true),
            "SELECT * FROM orders WHERE customer_id = $1 AND (placed_at, id) > ($2, $3) \
             ORDER BY placed_at ASC, id ASC LIMIT $4"
        );
    }

    #[test]
    fn a_page_binds_no_time_that_postgres_does_not_hold() {
        let cursor = |time| TimeAndId::new(time, Uuid::nil()).to_cursor();
        // 4714-11-24T00:00:00Z BC, the earliest that it holds, and the
        // microsecond before it.
        let earliest = cursor(at(-210_866_803_200, 0));
        let before = cursor(at(-210_866_803_201, 999_999_000));

        assert_eq!(
            sql(&PageRequest::after(earliest, 5).unwrap(), false),
            "SELECT * FROM orders WHERE (placed_at, id) < ($1, $2) \
             ORDER BY placed_at DESC, id DESC LIMIT $3"
        );
        for cursor in [before, cursor(Timestamp::MIN)] {
            assert_eq!(
                sql(&PageRequest::after(cursor.clone(), 5).unwrap(), false),
                "SELECT * FROM orders WHERE FALSE ORDER BY placed_at DESC, id DESC LIMIT $1"
            );
            assert_eq!(
                sql(&PageRequest::before(cursor, 5).unwrap(), true),
                "SELECT * FROM orders WHERE customer_id = $1 AND TRUE \
                 ORDER BY placed_at ASC, id ASC LIMIT $2"
            );
        }
    }

    #[test]
    fn the_wait_for_the_migration_lock_ends_at_the_smaller_timeout_that_is_set() {
        let limit = |setting, millis| {
            Some(LockWaitLimit {
                setting,
                timeout: Duration::from_millis(millis),
            })
        };

        // 0 turns a timeout off, as it does in Postgres.
        assert_eq!(LockWaitLimit::from_millis(0, 0), None);
        assert_eq!(
            LockWaitLimit::from_millis(5_000, 0),
            limit("lock_timeout", 5_000)
        );
        assert_eq!(
            LockWaitLimit::from_millis(0, 1_500),
            limit("statement_timeout", 1_500)
        );
        assert_eq!(
            LockWaitLimit::from_millis(5_000, 1_500),
            limit("statement_timeout", 1_500)
        );
        assert_eq!(
            LockWaitLimit::from_millis(1_500, 5_000),
            limit("lock_timeout", 1_500)
        );
        assert_eq!(
            LockWaitLimit::from_millis(2_000, 2_000),
            limit("lock_timeout", 2_000)
        );
        // Postgres refuses a negative timeout; were one read, it would set
        // no limit.
        assert_eq!(
            LockWaitLimit::from_millis(-1, 2_000),
            limit("statement_timeout", 2_000)
        );
    }

    #[test]
    fn the_migration_locks_holders_are_read_as_pg_locks_shows_the_lock() {
        // A `bigint` key's high half is the `classid`, its low half the
        // `objid`, and `objsubid` is 1; two `int4` keys show as `objsubid` 2.
        let classid = MIGRATION_LOCK >> 32;
        let objid = MIGRATION_LOCK & 0xffff_ffff;

        assert_eq!((classid, objid), (1_650_814_580, 1_869_441_383));
        assert!(
            MIGRATION_LOCK_HOLDERS.contains(&format!(
                "l.classid = {classid} AND l.objid = {objid} AND l.objsubid = 1 AND l.granted"
            )),
            "{MIGRATION_LOCK_HOLDERS}"
        );
    }
}
