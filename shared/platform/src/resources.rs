//! Each module's database and cache, connected.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error as StdError,
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use redis::RedisError;
use sqlx::PgPool;
use tokio::task::{self, JoinSet};
use tracing::instrument::WithSubscriber as _;

use crate::{
    cache::{
        Cache, MemoryCache, Namespaced, PerTenant, RedisCache, RedisConnection, ping_redis,
        redis_connection, redis_connection_apart,
    },
    config::{Config, DatabaseEndpoint, Endpoint},
    database::{self, Database, Failing, KEEP_EVERY, Lending, OwnSessions, Pass, ReadYourWrites},
};

/// How each pool of [`Resources`] opens its connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// When a query first needs one, and keeps none open: for a command that
    /// does its work once and ends, and for `work`, whose jobs are tried
    /// again when they fail.
    OnFirstUse,
    /// As a query first needs one, and also to keep as many open as its
    /// database's `*_MIN_CONNECTIONS` say, all by default: for `serve`, so
    /// that a flood of requests finds them open, with
    /// [`Resources::open_minimums`] as it starts and
    /// [`Resources::keep_minimums`] while it runs (ADR 0136).
    KeepMinimum,
}

/// What a module is given: its database, and its cache.
#[derive(Clone)]
pub struct ModuleResources {
    pub database: Database,
    /// The module's alone: on a shared cache server, its keys are prefixed
    /// with its name. Without a cache server, it is in this process's
    /// memory.
    pub cache: Arc<dyn Cache>,
    /// The module's cache server itself, on its writer alone, for what the
    /// module keeps there that is not a cache and every instance must
    /// share: [`RedisCache::command`]. `None` without a cache server.
    ///
    /// It has a connection that nothing else uses, on a thread that serves
    /// no requests ([`redis_connection_apart`]). A request fails without
    /// such an answer, and one answer that comes too late fails every
    /// request that needs one, for a [`RedisCache::PAUSE`]. So neither a
    /// crowd of other commands holds it up, nor a flood that keeps the
    /// threads that serve requests busy (ADR 0132).
    pub cache_server: Option<RedisCache>,
}

/// Every module's database and cache, as [`Config::modules`] says. There
/// is one pool for each distinct database URL and one connection for each
/// distinct cache URL, however many modules use it, so by default every
/// module shares one pool of the central database. What is not a cache has
/// connections of its own: [`ModuleResources::cache_server`], and
/// [`cache_server_apart`](Self::cache_server_apart).
pub struct Resources {
    modules: BTreeMap<String, ModuleResources>,
    /// The writer of each module's cache server, for the modules that have
    /// one.
    cache_servers: BTreeMap<String, Endpoint>,
    /// Each distinct pool.
    pools: Vec<Pool>,
    /// Each distinct cache connection, with the variable that first named its
    /// URL.
    caches: Vec<(String, RedisConnection)>,
    /// Where callers' windows of read-your-writes are kept: see
    /// [`read_your_writes`](Self::read_your_writes).
    read_your_writes: Option<ReadYourWrites>,
    /// See [`with_tenants`](Self::with_tenants).
    has_tenants: bool,
}

/// A distinct pool of [`Resources`].
struct Pool {
    /// Its URL, and the variable that names it: [`Config::databases`].
    endpoint: Endpoint,
    pool: PgPool,
    /// How many of its connections it keeps open, with
    /// [`Resources::open_minimums`] and [`Resources::keep_minimums`]: its
    /// database's `*_MIN_CONNECTIONS` with [`Opening::KeepMinimum`], 0
    /// otherwise. Never sqlx's own minimum, which stays 0
    /// ([`database::pool`]).
    minimum: u32,
    /// Whether its connections limit their statements' waits for a lock.
    sessions: OwnSessions,
}

/// How many connections a pool has: see [`Resources::pool_use`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolUse<'a> {
    /// The variable that names the pool ([`Config::databases`]), never its
    /// URL.
    pub name: &'a str,
    /// Those that a query or a transaction holds, and those that are being
    /// opened or closed.
    pub used: u32,
    /// Those that are open, and wait for the next query.
    pub idle: u32,
    /// The most that it may have.
    pub limit: u32,
}

/// Names the variable at fault, never its URL, which may hold a password.
/// The cause is part of the message rather than a separate source, so that
/// it is logged once.
#[derive(Debug, thiserror::Error)]
pub enum ResourceError {
    #[error("{variable} is not a usable URL: {cause}")]
    InvalidUrl {
        variable: String,
        cause: Box<dyn StdError + Send + Sync>,
    },
    #[error("the server at {variable} does not answer: {cause}")]
    Unavailable {
        variable: String,
        cause: Box<dyn StdError + Send + Sync>,
    },
    /// Nothing went to a server off this machine without that proof, unless
    /// the URL or `PGSSLMODE` said that it may (ADR 0135).
    #[error(
        "{variable} names a server that did not prove over TLS who it is: {cause}. For a \
         certificate that an authority of your own signed, add \
         sslmode=verify-full&sslrootcert=<its file> to the URL. On a network that you trust \
         with the password and the data, sslmode=require takes a certificate from anyone, \
         for any name, and sslmode=disable a server without TLS"
    )]
    Unproven {
        variable: String,
        cause: Box<dyn StdError + Send + Sync>,
    },
    /// See [`Lending::MixedStatements`].
    #[error(
        "the connection pooler at {0} does not keep its clients' prepared statements apart by \
         names of its own, so a request could run another request's statement: PgBouncer gives \
         them such names from 1.21 on, with max_prepared_statements above 0"
    )]
    MixesStatements(String),
    /// See [`Lending::Transactions`]. The lock of a process that migrates,
    /// and what it sets for its session, would stay with the pooler.
    #[error(
        "{0} names a connection pooler that lends its connections for one transaction at a time, \
         and migrations need a session of their own: run `migrate` with a URL that names Postgres \
         itself, and set DATABASE_RUN_MIGRATIONS=false for every other command"
    )]
    MigratesThroughAPooler(String),
    /// At any other level, a statement can miss what was committed while it,
    /// or one before it, waited for a lock, or fail for it (ADR 0130).
    #[error(
        "{variable} names a database that runs transactions at {level:?} by default, and the \
         server's checks hold only at \"read committed\": set default_transaction_isolation to \
         that, for the database or for the role that has another, then have any connection pooler \
         in front of it replace its connections"
    )]
    Isolation { variable: String, level: String },
    #[error("no module named {0:?} was configured")]
    UnknownModule(String),
    /// Postgres takes no more connections, or is too slow to open them.
    #[error(
        "the pool of {variable} opened {held} of the {minimum} connections that it keeps open, \
         then: {cause}. Let the database take more connections, or have the pool keep fewer open \
         with {name}_MIN_CONNECTIONS"
    )]
    BelowMinimum {
        variable: String,
        name: String,
        held: u32,
        minimum: u32,
        cause: Box<dyn StdError + Send + Sync>,
    },
}

impl Resources {
    /// Sets up every module's database and cache, then checks that every
    /// database answers, proves who it is where it must ([`database::pool`]),
    /// and runs transactions at `READ COMMITTED` by default, and that no
    /// connection pooler in front of one could mix up its clients'
    /// statements, or, where this process `migrates`, stands in the way of
    /// that. Behind one that lends its connections for a transaction, the
    /// pools set nothing on theirs, and it warns where a statement then waits
    /// for a lock for good ([`database::LOCK_WAIT`]). Caches are not checked:
    /// see [`check_caches`](Self::check_caches). The checks take connections
    /// of their own, and leave the pools as they were: see
    /// [`open_minimums`](Self::open_minimums).
    pub async fn connect(
        config: &Config,
        migrates: bool,
        opening: Opening,
    ) -> Result<Self, ResourceError> {
        let resources = Self::new(config, opening)?;
        for Pool {
            endpoint,
            pool,
            sessions,
            ..
        } in &resources.pools
        {
            let variable = &endpoint.variable;
            // Each module's migrations run on its writer, whose variable is
            // the one to change. The pool may go by another.
            let mut writers = config
                .modules
                .values()
                .map(|module| &module.database.writer);
            let migrated = writers.find(|writer| migrates && writer.endpoint.url == endpoint.url);

            let found = database::lending(pool).await.map_err(|err| {
                if database::failed_over_tls(&err) {
                    ResourceError::Unproven {
                        variable: variable.clone(),
                        cause: err.into(),
                    }
                } else {
                    unavailable(variable, err)
                }
            })?;
            match (found.lending, migrated) {
                (Lending::MixedStatements, _) => {
                    return Err(ResourceError::MixesStatements(variable.clone()));
                }
                (Lending::Transactions, Some(writer)) => {
                    let variable = writer.endpoint.variable.clone();
                    return Err(ResourceError::MigratesThroughAPooler(variable));
                }
                (Lending::Transactions, None) => {
                    sessions.are_lent();
                    if found.waits_for_good {
                        tracing::warn!(
                            variable = %variable,
                            "behind this connection pooler, a statement waits for a lock for as \
                             long as another transaction holds it: while somebody locks a table, \
                             the requests that need it can take every connection. Run ALTER ROLE \
                             <role> SET lock_timeout = '2s' for the role that it connects as, \
                             then have the pooler replace its connections, as {} says",
                            kernel::document!(
                                "docs/guides/run-the-image.md#5-put-a-connection-pooler-in-front-of-postgres"
                            )
                        );
                    }
                }
                (Lending::Sessions, _) => {}
            }
            if let Some(level) = found.isolation {
                return Err(ResourceError::Isolation {
                    variable: variable.clone(),
                    level,
                });
            }
        }
        Ok(resources)
    }

    /// Sets up every module's database and cache without connecting: each
    /// pool and connection connects on first use, and each pool keeps
    /// connections open as `opening` says, once
    /// [`open_minimums`](Self::open_minimums) has opened them.
    pub fn new(config: &Config, opening: Opening) -> Result<Self, ResourceError> {
        let mut connections = Connections {
            opening,
            pools: HashMap::new(),
            caches: HashMap::new(),
            resources: Self {
                modules: BTreeMap::new(),
                cache_servers: BTreeMap::new(),
                pools: Vec::new(),
                caches: Vec::new(),
                read_your_writes: None,
                has_tenants: false,
            },
        };
        // First, so that each pool goes by the name that this gives it.
        for database in config.databases() {
            connections.pool(database)?;
        }
        for (name, module) in &config.modules {
            let database = Database::new(
                connections.pool(&module.database.writer)?,
                connections.pool(&module.database.reader)?,
            );
            let (cache, cache_server): (Arc<dyn Cache>, _) = match &module.cache {
                None => (Arc::new(MemoryCache::default()), None),
                Some(endpoints) => {
                    let redis = RedisCache::new(
                        &endpoints.writer.variable,
                        connections.cache(&endpoints.writer)?,
                        connections.cache(&endpoints.reader)?,
                    );
                    let server = cache_server(&endpoints.writer)?;
                    connections
                        .resources
                        .cache_servers
                        .insert(name.clone(), endpoints.writer.clone());
                    (
                        Arc::new(Namespaced::new(Arc::new(redis), name)),
                        Some(server),
                    )
                }
            };
            connections.resources.modules.insert(
                name.clone(),
                ModuleResources {
                    database,
                    cache,
                    cache_server,
                },
            );
        }
        if config.keeps_read_your_writes() {
            connections.resources.read_your_writes = Some(connections.read_your_writes(
                config.cache.as_ref().map(|endpoints| &endpoints.writer),
                config.database.read_your_writes,
            )?);
        }
        Ok(connections.resources)
    }

    /// Where callers' windows of read-your-writes are kept, for `framework` to
    /// send a caller's reads to the writers for
    /// `DATABASE_READ_YOUR_WRITES_SECS` after they write. `None` when no
    /// module reads from a replica, since every read is then the writer's,
    /// and when the setting is 0: nothing asks a cache then.
    ///
    /// The windows are kept on the central cache server's writer
    /// (`CACHE_URL`, never `CACHE_READ_URL`), which every instance shares;
    /// without one, in this process's memory, which suits one instance.
    pub fn read_your_writes(&self) -> Option<ReadYourWrites> {
        self.read_your_writes.clone()
    }

    /// The same, in a deployment that has tenants
    /// ([ADR 0220](../../../docs/adr/0220-keep-each-tenants-rows-apart.md)):
    /// what each module keeps in its database and its cache is that of whom
    /// the task works for ([`tenants::working_for`](crate::tenants::working_for)),
    /// but for the modules of which `is_the_deployments` says that all they
    /// keep is the deployment's, whoever is served.
    #[must_use]
    pub fn with_tenants(mut self, is_the_deployments: impl Fn(&str) -> bool) -> Self {
        if self.has_tenants {
            return self;
        }
        self.has_tenants = true;
        for (name, module) in &mut self.modules {
            let database = module.database.clone().with_tenants();
            if is_the_deployments(name) {
                module.database = database.of_the_deployment();
            } else {
                module.database = database;
                module.cache = Arc::new(PerTenant::new(Arc::clone(&module.cache)));
            }
        }
        self
    }

    /// Whether they are those of a deployment that has tenants.
    pub fn has_tenants(&self) -> bool {
        self.has_tenants
    }

    /// The database and cache of the module called `name`.
    pub fn module(&self, name: &str) -> Result<ModuleResources, ResourceError> {
        self.modules
            .get(name)
            .cloned()
            .ok_or_else(|| ResourceError::UnknownModule(name.to_owned()))
    }

    /// The cache server of the module called `name`, as
    /// [`ModuleResources::cache_server`] is, over one more connection, made
    /// on first use, and with a [`RedisCache::PAUSE`] of its own. Each call
    /// makes another. `None` without a cache server.
    ///
    /// For what may send the server far more commands than the module does,
    /// such as the counts of requests: over the same connection, the
    /// module's commands would wait behind all of those, and one of those
    /// that got no answer in time would fail the module's commands too, for
    /// a pause.
    pub fn cache_server_apart(&self, name: &str) -> Result<Option<RedisCache>, ResourceError> {
        if !self.modules.contains_key(name) {
            return Err(ResourceError::UnknownModule(name.to_owned()));
        }
        self.cache_servers.get(name).map(cache_server).transpose()
    }

    /// Checks that every database answers, writers and readers, each
    /// once. The server cannot work without them. The error names the
    /// variable of the first that does not answer.
    pub async fn check_databases(&self) -> Result<(), ResourceError> {
        for Pool { endpoint, pool, .. } in &self.pools {
            database::ping(pool)
                .await
                .map_err(|err| unavailable(&endpoint.variable, err))?;
        }
        Ok(())
    }

    /// Opens the connections that each pool keeps open, one pool after
    /// another, and within a pool one connection after another, each within
    /// the time that a request waits for one: `serve` calls this as it
    /// starts, before readiness first says yes, so that a flood finds them
    /// open, even one that leaves no time to open them (ADR 0136). Without
    /// [`Opening::KeepMinimum`], or where a minimum is 0, it opens none.
    /// Fails where Postgres takes no more connections, or is too slow to
    /// open one, naming the pool's variable.
    pub async fn open_minimums(&self) -> Result<(), ResourceError> {
        for Pool {
            endpoint,
            pool,
            minimum,
            ..
        } in &self.pools
        {
            database::open_minimum(pool, *minimum)
                .await
                .map_err(|(held, err)| ResourceError::BelowMinimum {
                    variable: endpoint.variable.clone(),
                    name: endpoint.variable.trim_end_matches("_URL").to_owned(),
                    held,
                    minimum: *minimum,
                    cause: err.into(),
                })?;
        }
        Ok(())
    }

    /// Keeps open, from now on, the connections that each pool keeps open:
    /// every [`KEEP_EVERY`], [`database::close_unanswering`], then
    /// [`database::open_minimum`], for each pool, in a task of its own, so
    /// that a pool that Postgres or the network holds up holds up no other.
    /// A pool that cannot open them all is logged at `WARN` at the first
    /// pass that finds it short, and again at most once a minute while
    /// passes still find it short; at `INFO` at the first pass that ends
    /// with them idle again, each having answered in it: never while
    /// Postgres refuses them, but maybe late, and, while requests use the
    /// pool, not until its load drops. A pass that cannot tell, as where
    /// requests use the pool and it counts them all, logs only at `DEBUG`;
    /// idle connections that gave no answer, and were closed, are logged at
    /// `INFO`; the end of a pool's task, which only a panic ends, at
    /// `ERROR`. sqlx logs nothing of those that the keeper closes, but warns
    /// of each wait for a connection that takes more than 2 seconds, the
    /// keeper's as a request's: as when Postgres takes connections again 2
    /// seconds or more into a pass (ADR 0136).
    /// Runs until it is dropped; `serve` spawns it once it has opened them.
    pub fn keep_minimums(&self) -> impl Future<Output = ()> + Send + 'static {
        self.keep_minimums_every(KEEP_EVERY)
    }

    fn keep_minimums_every(&self, every: Duration) -> impl Future<Output = ()> + Send + 'static {
        let pools: Vec<_> = self
            .pools
            .iter()
            .filter(|kept| kept.minimum > 0)
            .map(|kept| {
                let variable = kept.endpoint.variable.clone();
                (variable, kept.pool.clone(), kept.minimum)
            })
            .collect();
        async move {
            // Dropped, it ends them.
            let mut keepers = JoinSet::new();
            let mut variables = HashMap::new();
            for (variable, pool, minimum) in pools {
                let keeping = variable.clone();
                let keeper = async move {
                    let short = Shortfall::default();
                    loop {
                        tokio::time::sleep(every).await;
                        keep(&keeping, &pool, minimum, &short).await;
                    }
                };
                let id = keepers.spawn(keeper.with_current_subscriber()).id();
                variables.insert(id, variable);
            }
            say_each_end(keepers, &variables).await;
        }
    }

    /// How many connections each pool has now. It asks no database, and
    /// waits for nothing.
    pub fn pool_use(&self) -> impl Iterator<Item = PoolUse<'_>> {
        self.pools.iter().map(|Pool { endpoint, pool, .. }| {
            let idle = u32::try_from(pool.num_idle()).unwrap_or(u32::MAX);
            PoolUse {
                name: &endpoint.variable,
                // Both numbers may change between one look and the next.
                used: pool.size().saturating_sub(idle),
                idle,
                limit: pool.options().get_max_connections(),
            }
        })
    }

    /// Checks that every cache server answers, each once. The server works
    /// without them: a cache that does not answer costs time, as the
    /// adapters that use it fall back to their source, but fails nothing.
    pub async fn check_caches(&self) -> Result<(), ResourceError> {
        for (variable, connection) in &self.caches {
            ping_redis(connection)
                .await
                .map_err(|err| unavailable(variable, err))?;
        }
        Ok(())
    }
}

/// Keeps `minimum` of `pool`'s connections open, once, and logs what that
/// found: idle connections that gave no answer, as when Postgres has
/// restarted or failed over, and a pool that stays short: as that starts,
/// again at most once a minute while passes still find it short
/// ([`Shortfall`]), and once it is over: only a pass that ends with
/// `minimum` connections idle, each of which answered in it, and whose own
/// attempt did not fail, ends that. So the end can be said late, never
/// while Postgres refuses connections, and, for a pool in use, maybe not
/// until its load drops. A pass in which requests use the pool, and it
/// counts `minimum`, but that cannot tell whether it holds it, since sqlx
/// counts a place from before its connection opens, changes nothing that
/// was said (ADR 0136). sqlx logs nothing of the connections that this
/// closes; what it logs otherwise, [`Resources::keep_minimums`] says.
async fn keep(variable: &str, pool: &PgPool, minimum: u32, short: &Shortfall) {
    // Said as soon as it is known: opening may then take as long again.
    let asked = database::close_unanswering(pool).await;
    say_closed(variable, asked.closed);
    // It takes each idle connection, and asks it, or none, where requests
    // use the pool.
    let asked_each = asked.answered + asked.closed > 0;
    let (also, pass) = database::open_minimum_closing(pool, minimum, asked_each).await;
    say_closed(variable, also.closed);
    // Taken as the pass ends, which may be many seconds after it began, so
    // that the warnings of one shortfall are a minute apart at least.
    let now = tokio::time::Instant::now();
    match pass {
        Pass::Holds => {
            if short.ends(now) {
                tracing::info!(
                    pool = variable,
                    minimum,
                    "the pool holds the connections that it keeps open again"
                );
            }
        }
        Pass::Unknown(held, error) => {
            tracing::debug!(
                pool = variable,
                held,
                minimum,
                error = error.as_ref().map(tracing::field::display),
                "requests use the pool, which counts the connections that it keeps open: \
                 the pass cannot tell whether it holds them"
            );
        }
        Pass::Short(held, error) => {
            if short.warns(now) {
                tracing::warn!(
                    pool = variable,
                    held,
                    minimum,
                    error = %error,
                    "the pool holds fewer connections than it keeps open, and cannot open more: \
                     check that Postgres answers, and takes as many connections as the pools keep \
                     open (DATABASE_MIN_CONNECTIONS and the like). {} says how to count them",
                    kernel::document!(
                        "docs/guides/run-the-image.md#4-count-the-databases-connections"
                    )
                );
            } else {
                tracing::debug!(
                    pool = variable,
                    held,
                    minimum,
                    error = %error,
                    "the pool still cannot open the connections that it keeps open"
                );
            }
        }
    }
}

/// How long a pool's keeper waits, while its passes still find the pool
/// short, before it warns of that again (ADR 0136).
const WARN_AGAIN: Duration = Duration::from_secs(60);

/// What a pool's keeper has said of the pool's shortfall: when a pass last
/// found the pool short, as [`Failing`] keeps it, and when the keeper last
/// warned of that.
///
/// Only a pass that ends with the pool's minimum idle, each having answered
/// in it, ends a shortfall, and a pool in use may have none until its load
/// drops: so the keeper warns again, at most once a minute, while passes
/// still find the pool short, and an outage whose end no pass saw does not
/// keep a later one quiet.
#[derive(Debug, Default)]
struct Shortfall {
    failing: Failing,
    /// When the keeper last warned of the shortfall, until it ends.
    warned: Mutex<Option<tokio::time::Instant>>,
}

impl Shortfall {
    /// Records that a pass found the pool short at `now`, and says whether
    /// to warn of it: where no shortfall was on record, or the last warning
    /// is [`WARN_AGAIN`] old or more. A warning is recorded as given.
    fn warns(&self, now: tokio::time::Instant) -> bool {
        let first = self.failing.starts(now);
        let mut warned = self.warned.lock().unwrap_or_else(PoisonError::into_inner);
        let due = first || warned.is_none_or(|last| now.duration_since(last) >= WARN_AGAIN);
        if due {
            *warned = Some(now);
        }
        due
    }

    /// Whether a pass that found the pool holding its minimum at `now` ends
    /// the shortfall, as [`Failing::ends`] says: that also ends the record
    /// of its last warning.
    fn ends(&self, now: tokio::time::Instant) -> bool {
        let ended = self.failing.ends(now);
        if ended {
            *self.warned.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        ended
    }
}

/// Logs that `closed` idle connections of the pool of `variable` gave no
/// answer, and were closed, where there were any.
fn say_closed(variable: &str, closed: u32) {
    if closed > 0 {
        tracing::info!(
            pool = variable,
            closed,
            "idle connections of the pool gave no answer within 5 seconds, as when Postgres has \
             restarted or failed over, or the network to it is down: they are closed, and the \
             pool opens others in their place at once, or logs that it cannot"
        );
    }
}

/// Waits for each task of `keepers` to end, and logs each end, naming its
/// pool by its variable in `variables`: each runs as long as the process,
/// and only a panic ends one. Dropped, it ends them.
async fn say_each_end(mut keepers: JoinSet<()>, variables: &HashMap<task::Id, String>) {
    while let Some(ended) = keepers.join_next_with_id().await {
        let (id, error) = match ended {
            Ok((id, ())) => (id, None),
            Err(err) => (err.id(), Some(err)),
        };
        tracing::error!(
            pool = variables.get(&id).map_or("", String::as_str),
            error = error.as_ref().map(tracing::field::display),
            "the task that keeps the pool's connections open has ended: the pool keeps none open \
             from now on, until the process restarts"
        );
    }
}

/// Builds [`Resources`], making each pool and connection once per URL.
struct Connections {
    opening: Opening,
    pools: HashMap<String, PgPool>,
    caches: HashMap<String, RedisConnection>,
    resources: Resources,
}

impl Connections {
    /// Whatever names a URL gives its pool the same size and the same
    /// minimum: the configuration refuses two
    /// ([`ConfigError::PoolOfTwoSizes`](crate::config::ConfigError::PoolOfTwoSizes),
    /// [`ConfigError::PoolOfTwoMinimums`](crate::config::ConfigError::PoolOfTwoMinimums)).
    fn pool(&mut self, database: &DatabaseEndpoint) -> Result<PgPool, ResourceError> {
        let endpoint = &database.endpoint;
        if let Some(pool) = self.pools.get(&endpoint.url) {
            return Ok(pool.clone());
        }
        let minimum = match self.opening {
            Opening::OnFirstUse => 0,
            Opening::KeepMinimum => database.min_connections(),
        };
        let sessions = OwnSessions::default();
        let size = database.max_connections;
        let pool = database::pool_of(&endpoint.url, size, minimum, &sessions).map_err(|err| {
            ResourceError::InvalidUrl {
                variable: endpoint.variable.clone(),
                cause: err.into(),
            }
        })?;
        self.pools.insert(endpoint.url.clone(), pool.clone());
        self.resources.pools.push(Pool {
            endpoint: endpoint.clone(),
            pool: pool.clone(),
            minimum,
            sessions,
        });
        Ok(pool)
    }

    fn cache(&mut self, endpoint: &Endpoint) -> Result<RedisConnection, ResourceError> {
        if let Some(connection) = self.caches.get(&endpoint.url) {
            return Ok(connection.clone());
        }
        let connection = cache_connection(endpoint, redis_connection)?;
        self.caches.insert(endpoint.url.clone(), connection.clone());
        self.resources
            .caches
            .push((endpoint.variable.clone(), connection.clone()));
        Ok(connection)
    }

    /// Windows of `window`, on the cache server at `writer`, read and
    /// written there alone, or in this process's memory without one.
    fn read_your_writes(
        &mut self,
        writer: Option<&Endpoint>,
        window: Duration,
    ) -> Result<ReadYourWrites, ResourceError> {
        let cache: Arc<dyn Cache> = match writer {
            None => Arc::new(MemoryCache::default()),
            Some(writer) => {
                let connection = self.cache(writer)?;
                Arc::new(RedisCache::new(
                    &writer.variable,
                    connection.clone(),
                    connection,
                ))
            }
        };
        Ok(ReadYourWrites::new(cache, window))
    }
}

/// A new connection to the cache server at `endpoint`, made on first use:
/// `open` says where it lives.
fn cache_connection(
    endpoint: &Endpoint,
    open: fn(&str) -> Result<RedisConnection, RedisError>,
) -> Result<RedisConnection, ResourceError> {
    open(&endpoint.url).map_err(|err| ResourceError::InvalidUrl {
        variable: endpoint.variable.clone(),
        cause: err.into(),
    })
}

/// The cache server at `writer`, read and written there alone, over a new
/// connection that nothing else uses: see [`ModuleResources::cache_server`].
fn cache_server(writer: &Endpoint) -> Result<RedisCache, ResourceError> {
    let connection = cache_connection(writer, redis_connection_apart)?;
    Ok(RedisCache::new(
        &writer.variable,
        connection.clone(),
        connection,
    ))
}

fn unavailable(variable: &str, err: impl StdError + Send + Sync + 'static) -> ResourceError {
    ResourceError::Unavailable {
        variable: variable.to_owned(),
        cause: err.into(),
    }
}

#[cfg(test)]
mod tests {
    use kernel::TenantId;
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };
    use uuid::Uuid;

    use crate::{
        cache::tests::{FakeServer, as_a_primary, on_a_busy_runtime},
        tenants::working_for,
        testing::pooler::{LIMITED, Lend, Names, pooler},
    };

    use super::*;

    fn config(vars: &[(&str, &str)]) -> Config {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        Config::from_lookup("my-api", &["orders", "files"], |name| match name {
            "AUTH_JWT_SECRET" => Some("a-secret-of-at-least-thirty-two-bytes".to_owned()),
            _ => vars.get(name).map(|value| (*value).to_owned()),
        })
        .expect("a valid configuration")
    }

    fn resources(vars: &[(&str, &str)]) -> Result<Resources, ResourceError> {
        Resources::new(&config(vars), Opening::OnFirstUse)
    }

    fn databases(resources: &Resources) -> Vec<&str> {
        let pools = resources.pools.iter();
        sorted(pools.map(|pool| pool.endpoint.variable.as_str()))
    }

    fn caches(resources: &Resources) -> Vec<&str> {
        let caches = resources.caches.iter();
        sorted(caches.map(|(variable, _)| variable.as_str()))
    }

    fn sorted<'a>(variables: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
        let mut variables: Vec<&str> = variables.collect();
        variables.sort_unstable();
        variables
    }

    #[tokio::test]
    async fn modules_share_one_pool_of_the_central_database_by_default() {
        let resources = resources(&[("DATABASE_URL", "postgres://central/app")]).unwrap();

        assert_eq!(databases(&resources), ["DATABASE_URL"]);
        assert!(resources.caches.is_empty());
        assert!(
            resources
                .module("orders")
                .is_ok_and(|orders| orders.cache_server.is_none())
        );
        assert!(matches!(
            resources.module("billing"),
            Err(ResourceError::UnknownModule(_))
        ));
    }

    /// But for what a module says is the deployment's, which is everybody's.
    #[tokio::test]
    async fn with_tenants_a_module_keeps_what_is_of_whom_the_task_works_for() {
        let plain = resources(&[("DATABASE_URL", "postgres://central/app")]).unwrap();
        assert!(!plain.has_tenants() && !plain.module("orders").unwrap().database.has_tenants());

        let resources = plain.with_tenants(|module| module == "files");
        // Twice is as once: the program and a test may both say it.
        let resources = resources.with_tenants(|_| panic!("it was said before"));
        assert!(resources.has_tenants());
        let (acme, globex) = (TenantId::generate(), TenantId::generate());
        let kept = async |module: &str, whom: TenantId, value: &[u8]| {
            let ModuleResources {
                database, cache, ..
            } = resources.module(module).unwrap();
            assert!(database.has_tenants());
            working_for(whom, async {
                let before = cache.get("key").await.unwrap();
                cache
                    .set("key", value, Duration::from_secs(60))
                    .await
                    .unwrap();
                (database.tenant_id().unwrap(), before)
            })
            .await
        };

        assert_eq!(kept("orders", acme, b"acme").await, (acme.as_uuid(), None));
        let its_own = (globex.as_uuid(), None);
        assert_eq!(kept("orders", globex, b"globex").await, its_own);
        let of_acme = (acme.as_uuid(), Some(b"acme".to_vec()));
        assert_eq!(kept("orders", acme, b"again").await, of_acme);

        assert_eq!(kept("files", acme, b"all").await, (Uuid::nil(), None));
        let of_everybody = (Uuid::nil(), Some(b"all".to_vec()));
        assert_eq!(kept("files", globex, b"all").await, of_everybody);
        let orders = resources.module("orders").unwrap();
        assert!(orders.database.tenant_id().is_err(), "nobody said whose");
    }

    #[tokio::test]
    async fn each_distinct_url_gets_one_pool_and_one_connection() {
        let resources = resources(&[
            ("DATABASE_URL", "postgres://central/app"),
            ("DATABASE_READ_URL", "postgres://replica/app"),
            ("FILES_DATABASE_URL", "postgres://files/app"),
            // The same server as the central one, under another name.
            ("ORDERS_DATABASE_URL", "postgres://central/app"),
            ("CACHE_URL", "redis://central:6379"),
            ("FILES_CACHE_URL", "redis://files:6379"),
        ])
        .unwrap();

        // files: its own database, read and written. orders: the central
        // database, read and written there, as ORDERS_DATABASE_URL says. No
        // module reads the replica.
        assert_eq!(
            databases(&resources),
            ["DATABASE_URL", "FILES_DATABASE_URL"]
        );
        assert_eq!(caches(&resources), ["CACHE_URL", "FILES_CACHE_URL"]);
        let cache_server = |module| resources.module(module).unwrap().cache_server;
        assert!(cache_server("orders").is_some() && cache_server("files").is_some());
    }

    #[tokio::test]
    async fn each_pool_is_as_large_as_its_database_says() {
        let resources = resources(&[
            ("DATABASE_URL", "postgres://central/app"),
            ("DATABASE_MAX_CONNECTIONS", "20"),
            ("DATABASE_READ_URL", "postgres://replica/app"),
            ("DATABASE_READ_MAX_CONNECTIONS", "5"),
            ("FILES_DATABASE_URL", "postgres://files/app"),
            ("FILES_DATABASE_MAX_CONNECTIONS", "3"),
            // Another name for the same database, and so for its pool.
            ("ORDERS_DATABASE_URL", "postgres://central/app"),
            ("ORDERS_DATABASE_READ_URL", "postgres://replica/app"),
            ("ORDERS_DATABASE_READ_MAX_CONNECTIONS", "5"),
        ])
        .unwrap();

        let pools: Vec<_> = resources
            .pool_use()
            .map(|pool| (pool.name, pool.limit))
            .collect();
        assert_eq!(
            pools,
            [
                ("DATABASE_URL", 20),
                ("DATABASE_READ_URL", 5),
                ("FILES_DATABASE_URL", 3),
            ]
        );
        let size = |pool: &PgPool| pool.options().get_max_connections();
        let module = |name| resources.module(name).unwrap().database;
        for (name, writer, reader) in [("orders", 20, 5), ("files", 3, 3)] {
            let database = module(name);
            assert_eq!(size(database.writer().pool()), writer, "{name}");
            assert_eq!(size(database.reader().pool()), reader, "{name}");
        }
    }

    #[tokio::test]
    async fn a_pool_says_how_many_connections_it_has_in_use_and_idle() {
        let one_each: Lend = |client, _| client;
        let postgres = pooler(one_each, Names::PassedOn).await;
        let resources = resources(&[
            ("DATABASE_URL", &postgres),
            ("DATABASE_MAX_CONNECTIONS", "3"),
        ])
        .unwrap();
        let now = || {
            let pools: Vec<_> = resources.pool_use().collect();
            let [pool] = pools[..] else {
                panic!("one pool: {pools:?}");
            };
            assert_eq!((pool.name, pool.limit), ("DATABASE_URL", 3));
            (pool.used, pool.idle)
        };
        let orders = resources.module("orders").unwrap().database;

        assert_eq!(now(), (0, 0), "it connects on first use");
        let held = orders.writer().acquire().await.unwrap();
        let returned = orders.writer().acquire().await.unwrap();
        assert_eq!(now(), (2, 0));
        drop(returned);
        // It goes back in a task.
        let back = async {
            while now() != (1, 1) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        assert!(
            tokio::time::timeout(Duration::from_secs(10), back)
                .await
                .is_ok()
        );
        drop(held);
    }

    /// What stops the start with these variables, if anything does.
    async fn refusal(vars: &[(&str, &str)], migrates: bool) -> Option<String> {
        let connected = Resources::connect(&config(vars), migrates, Opening::OnFirstUse).await;
        connected.err().map(|err| err.to_string())
    }

    #[tokio::test]
    async fn a_database_that_does_not_answer_stops_the_start() {
        let hangs_up: Lend = |_, _| panic!("no database behind it");
        let pooler = pooler(hangs_up, Names::KeptApart).await;

        let refusal = refusal(&[("DATABASE_URL", &pooler)], false)
            .await
            .expect("no answer");
        assert!(
            refusal.starts_with("the server at DATABASE_URL does not answer"),
            "{refusal}"
        );
    }

    /// A server that tells each client that it offers no TLS, for as long as
    /// the runtime runs, and its port.
    async fn without_tls() -> u16 {
        let server = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let port = server.local_addr().expect("its address").port();
        tokio::spawn(async move {
            loop {
                let (mut client, _) = server.accept().await.expect("a client");
                let mut asked = [0; 8];
                if client.read_exact(&mut asked).await.is_ok() {
                    // The client has hung up by the next read.
                    let _ = client.write_all(b"N").await;
                }
            }
        });
        port
    }

    #[tokio::test]
    async fn a_server_that_does_not_prove_who_it_is_stops_the_start() {
        let port = without_tls().await;
        let url = format!("postgres://bento:password@db.example.com:{port}/app?hostaddr=127.0.0.1");

        let refusal = refusal(&[("DATABASE_URL", &url)], false)
            .await
            .expect("no TLS");

        assert!(
            refusal
                .starts_with("DATABASE_URL names a server that did not prove over TLS who it is: "),
            "{refusal}"
        );
        for advice in [
            "sslmode=verify-full&sslrootcert=",
            "sslmode=require",
            "sslmode=disable",
        ] {
            assert!(refusal.contains(advice), "{refusal}");
        }
        assert!(!refusal.contains("password@"), "{refusal}");
    }

    #[tokio::test]
    async fn a_pooler_that_mixes_statements_stops_the_start() {
        let one_each: Lend = |client, _| client;
        let one_for_all: Lend = |_, _| 0;
        let postgres = pooler(one_each, Names::PassedOn).await;
        let mixing = pooler(one_for_all, Names::PassedOn).await;

        assert_eq!(refusal(&[("DATABASE_URL", &postgres)], true).await, None);

        // Each database is checked, not only the first.
        let vars = [
            ("DATABASE_URL", postgres.as_str()),
            ("ORDERS_DATABASE_READ_URL", &mixing),
        ];
        let refusal = refusal(&vars, false).await.expect("mixed statements");
        assert!(
            refusal.starts_with("the connection pooler at ORDERS_DATABASE_READ_URL does not keep"),
            "{refusal}"
        );
    }

    #[tokio::test]
    async fn migrations_do_not_go_through_a_pooler_that_lends_for_a_transaction() {
        let one_each: Lend = |client, _| client;
        let one_for_all: Lend = |_, _| 0;
        let postgres = pooler(one_each, Names::PassedOn).await;
        let lending = pooler(one_for_all, Names::KeptApart).await;

        // Everything else does, and so do the reads of a process that
        // migrates.
        assert_eq!(refusal(&[("DATABASE_URL", &lending)], false).await, None);
        let vars = [
            ("DATABASE_URL", postgres.as_str()),
            ("DATABASE_READ_URL", &lending),
        ];
        assert_eq!(refusal(&vars, true).await, None);

        // The error names the variable that a module migrates on, whatever
        // else names the pooler.
        for vars in [
            &[
                ("DATABASE_URL", postgres.as_str()),
                ("ORDERS_DATABASE_URL", &lending),
            ][..],
            &[
                ("DATABASE_URL", &postgres),
                ("ORDERS_DATABASE_URL", &lending),
                ("ORDERS_DATABASE_READ_URL", &lending),
            ],
            &[
                ("DATABASE_URL", &lending),
                ("FILES_DATABASE_URL", &postgres),
                ("ORDERS_DATABASE_URL", &lending),
            ],
        ] {
            let refusal = refusal(vars, true).await.expect("no session of its own");
            assert!(
                refusal.starts_with("ORDERS_DATABASE_URL names a connection pooler that lends"),
                "{refusal}"
            );
        }
    }

    /// Another client would get what a connection sets there (ADR 0247). So
    /// its role has to limit how long a statement waits for a lock, and a
    /// start says so where it does not.
    #[tokio::test(flavor = "current_thread")]
    async fn behind_a_pooler_that_lends_for_a_transaction_a_start_warns_and_sets_nothing() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let without: Lend = |_, _| 0;
        let limited: Lend = |_, _| LIMITED;
        for (lend, warns) in [(without, 1), (limited, 0)] {
            let lending = pooler(lend, Names::KeptApart).await;
            let logged = crate::database::tests::Logged::of("platform::resources");

            let config = config(&[("DATABASE_URL", &lending)]);
            let resources = Resources::connect(&config, false, Opening::OnFirstUse)
                .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
                .await
                .expect("it starts");

            let lines = logged.take();
            assert_eq!(lines.len(), warns, "{lines:#?}");
            for line in lines {
                assert!(line.starts_with("WARN"), "{line}");
                assert!(line.contains("DATABASE_URL"), "{line}");
                assert!(line.contains("SET lock_timeout = '2s'"), "{line}");
            }
            // The pooler hangs up on one that sets anything.
            let orders = resources.module("orders").expect("a module").database;
            let opened = orders.writer().acquire().await.map(drop);
            opened.expect("a connection");
        }
    }

    #[tokio::test]
    async fn callers_windows_are_kept_only_where_a_module_reads_a_replica() {
        let window = |vars: &[(&str, &str)]| {
            resources(vars)
                .unwrap()
                .read_your_writes()
                .map(|windows| windows.window())
        };
        let central = ("DATABASE_URL", "postgres://central/app");
        let replica = ("DATABASE_READ_URL", "postgres://replica/app");
        let secs = |secs| ("DATABASE_READ_YOUR_WRITES_SECS", secs);

        assert_eq!(window(&[central]), None, "every read is the writer's");
        assert_eq!(
            window(&[central, ("DATABASE_READ_URL", "postgres://central/app")]),
            None,
            "the writer under another name"
        );
        assert_eq!(window(&[central, replica]), Some(Duration::from_secs(5)));
        assert_eq!(
            window(&[
                central,
                ("FILES_DATABASE_READ_URL", "postgres://files-replica/app")
            ]),
            Some(Duration::from_secs(5)),
            "one module's own replica"
        );
        assert_eq!(
            window(&[central, replica, secs("2")]),
            Some(Duration::from_secs(2))
        );
        assert_eq!(window(&[central, replica, secs("0")]), None, "turned off");
    }

    #[tokio::test]
    async fn callers_windows_are_kept_on_the_central_cache_servers_writer() {
        // Each module has a cache of its own, so that only the windows
        // could use the central one.
        let own_caches = [
            ("DATABASE_URL", "postgres://central/app"),
            ("CACHE_URL", "redis://central:6379"),
            ("CACHE_READ_URL", "redis://central-replica:6379"),
            ("ORDERS_CACHE_URL", "redis://orders:6379"),
            ("FILES_CACHE_URL", "redis://files:6379"),
        ];
        let replica = [("DATABASE_READ_URL", "postgres://replica/app")];

        let without = resources(&own_caches).unwrap();
        let with = resources(&[&own_caches[..], &replica[..]].concat()).unwrap();

        assert_eq!(caches(&without), ["FILES_CACHE_URL", "ORDERS_CACHE_URL"]);
        assert_eq!(
            caches(&with),
            ["CACHE_URL", "FILES_CACHE_URL", "ORDERS_CACHE_URL"],
            "the central server's writer, never its replica"
        );
    }

    #[tokio::test]
    async fn a_cache_server_apart_has_a_pause_of_its_own() {
        // Nothing listens on port 1.
        let resources = resources(&[
            ("DATABASE_URL", "postgres://central/app"),
            ("CACHE_URL", "redis://127.0.0.1:1"),
        ])
        .unwrap();
        let ping = async |server: &RedisCache| {
            let failure = server
                // `::redis`, the crate: here, `redis` is the module below.
                .command::<String>(::redis::cmd("PING"))
                .await
                .expect_err("nothing answers");
            let cause = failure.source().expect("an internal error has a cause");
            cause.to_string()
        };
        let apart = || resources.cache_server_apart("orders").unwrap().unwrap();
        let (one, other) = (apart(), apart());

        // What fails apart pauses only itself.
        assert!(ping(&one).await.contains("CACHE_URL failed"));
        assert!(ping(&one).await.contains("is paused after a failure"));
        let shared = resources.module("orders").unwrap().cache_server.unwrap();
        assert!(ping(&shared).await.contains("CACHE_URL failed"));
        assert!(ping(&other).await.contains("CACHE_URL failed"));

        assert_eq!(caches(&resources), ["CACHE_URL"], "not kept here");
        assert!(matches!(
            resources.cache_server_apart("billing"),
            Err(ResourceError::UnknownModule(_))
        ));
    }

    /// Commands on one connection take turns, so one that is lost, or in a
    /// crowd, fails what else is asked over it.
    #[tokio::test]
    async fn each_cache_server_has_a_connection_of_its_own() {
        let server = FakeServer::answering(as_a_primary);
        let resources = resources(&[
            ("DATABASE_URL", "postgres://central/app"),
            ("CACHE_URL", &server.url),
        ])
        .unwrap();
        let module = |name| resources.module(name).unwrap();
        for name in ["orders", "files"] {
            assert!(module(name).cache.get("a key").await.is_ok());
        }
        assert_eq!(server.connections(), 1, "the modules' caches share one");

        let apart = || resources.cache_server_apart("orders").unwrap();
        let cache_servers = [
            module("orders").cache_server,
            module("files").cache_server,
            apart(),
            apart(),
        ];
        for (opened, cache_server) in (1..).zip(cache_servers) {
            let cache_server = cache_server.expect("a cache server");
            // Kept between commands.
            for _ in 0..2 {
                let command = cache_server.command::<String>(::redis::cmd("GET"));
                assert_eq!(command.await.expect("the server's answer"), "value");
                assert_eq!(server.connections(), 1 + opened);
            }
        }
    }

    /// A flood keeps the runtime that serves requests busy. An answer that
    /// were read there would come too late, and pause its cache server.
    #[test]
    fn a_busy_runtime_holds_up_no_cache_server() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        // A pool starts its tasks on the runtime that it is made in.
        let _on_it = runtime.enter();
        let server = FakeServer::answering(as_a_primary);
        let resources = resources(&[
            ("DATABASE_URL", "postgres://central/app"),
            ("CACHE_URL", &server.url),
        ])
        .unwrap();
        for cache_server in [
            resources.module("orders").unwrap().cache_server,
            resources.cache_server_apart("orders").unwrap(),
        ] {
            let cache_server = cache_server.expect("a cache server");
            let command = cache_server.command::<String>(::redis::cmd("GET"));

            let answer = on_a_busy_runtime(&runtime, RedisCache::TIMEOUT, command);

            assert_eq!(answer.expect("the server's answer"), "value");
        }
    }

    /// The end of a keeper's task is logged, with its pool's variable, since
    /// the pool keeps none open from then on (ADR 0136).
    #[tokio::test]
    async fn the_end_of_a_keepers_task_is_logged() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let logged = crate::database::tests::Logged::of("platform::resources");
        let mut keepers = JoinSet::new();
        let id = keepers.spawn(async { panic!("the keeper's own") }).id();
        let variables = HashMap::from([(id, "ORDERS_DATABASE_URL".to_owned())]);

        say_each_end(keepers, &variables)
            .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
            .await;

        let lines = logged.take();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(
            lines[0].starts_with("ERROR")
                && lines[0].contains(r#"pool="ORDERS_DATABASE_URL""#)
                && lines[0].contains("panicked with message \"the keeper's own\""),
            "{lines:#?}"
        );
    }

    /// A pool whose every place a request holds while sqlx tries again to
    /// open a connection that Postgres refuses, as in an outage under load:
    /// sqlx counts a place from before its connection opens. The pool
    /// connects to a port that nothing listens on, which refuses at once.
    async fn held_by_refused_requests(size: u32) -> (PgPool, Vec<tokio::task::JoinHandle<()>>) {
        let closed = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port")
            .local_addr()
            .expect("its address");
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(size)
            .acquire_timeout(Duration::from_secs(30))
            .connect_lazy(&format!("postgres://{closed}/app?sslmode=disable"))
            .expect("a pool");
        let requests = (0..size)
            .map(|_| {
                let pool = pool.clone();
                tokio::spawn(async move {
                    let _refused = pool.acquire().await;
                })
            })
            .collect();
        while pool.size() < size {
            tokio::task::yield_now().await;
        }
        (pool, requests)
    }

    /// While requests hold every place of a pool, and Postgres refuses
    /// them, a pass of the keeper cannot tell whether Postgres answers: it
    /// says nothing, and a failure that it said had begun stands (ADR 0136).
    /// On one thread, so that the requests run only while the test waits.
    #[tokio::test(flavor = "current_thread")]
    async fn a_pass_while_refused_requests_hold_every_place_ends_no_failure() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let (pool, requests) = held_by_refused_requests(2).await;
        let logged = crate::database::tests::Logged::of("platform::resources");
        let short = Shortfall::default();
        let earlier = tokio::time::Instant::now()
            .checked_sub(Duration::from_secs(10))
            .expect("the clock has run for 10 seconds");
        assert!(short.warns(earlier), "a failure begins, and is warned of");

        keep("DATABASE_URL", &pool, 2, &short)
            .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
            .await;
        let held = pool.size();
        requests.iter().for_each(tokio::task::JoinHandle::abort);

        let lines = logged.take();
        assert!(lines.is_empty(), "{lines:#?}");
        assert_eq!(held, 2, "the requests held both places");
        assert_eq!(warned(&short), Some(earlier), "the warning stands");
        assert!(
            short.ends(tokio::time::Instant::now()),
            "the failure stands"
        );
    }

    /// The same pass, where no failure had begun, warns of nothing, and
    /// begins none.
    #[tokio::test(flavor = "current_thread")]
    async fn a_pass_while_refused_requests_hold_every_place_begins_no_failure() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let (pool, requests) = held_by_refused_requests(2).await;
        let logged = crate::database::tests::Logged::of("platform::resources");
        let short = Shortfall::default();

        keep("DATABASE_URL", &pool, 2, &short)
            .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
            .await;
        requests.iter().for_each(tokio::task::JoinHandle::abort);

        let lines = logged.take();
        assert!(lines.is_empty(), "{lines:#?}");
        assert_eq!(warned(&short), None, "no warning");
        assert!(short.warns(tokio::time::Instant::now()), "no failure began");
    }

    /// A pool of `size` connections to a port that nothing listens on,
    /// which refuses at once: a pass finds it short, holding none, once its
    /// attempt gives up, a tenth of a second in.
    async fn refusing(size: u32) -> PgPool {
        let closed = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port")
            .local_addr()
            .expect("its address");
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(size)
            .acquire_timeout(Duration::from_millis(100))
            .connect_lazy(&format!("postgres://{closed}/app?sslmode=disable"))
            .expect("a pool")
    }

    /// When the keeper last warned of the shortfall that `short` records.
    fn warned(short: &Shortfall) -> Option<tokio::time::Instant> {
        *short.warned.lock().expect("no test panicked holding it")
    }

    /// A shortfall is warned of as it starts, then at most once a minute
    /// until a pass ends it, which ends the record of its warnings: the next
    /// is warned of at once (ADR 0136).
    #[test]
    fn a_shortfall_is_warned_of_as_it_starts_then_at_most_once_a_minute() {
        let start = tokio::time::Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let short = Shortfall::default();

        let warnings: Vec<_> = [0, 10, 59, 60, 61, 119, 120]
            .into_iter()
            .map(|seconds| short.warns(at(seconds)))
            .collect();
        assert_eq!(
            warnings,
            [true, false, false, true, false, false, true],
            "at 0, 10, 59, 60, 61, 119 and 120 seconds"
        );
        assert!(!short.ends(at(124)), "too soon after the last failure");
        assert!(!short.warns(at(125)), "warned of 5 seconds ago");
        assert!(short.ends(at(130)), "a pass ends it");
        assert_eq!(warned(&short), None, "the end clears the warning");
        assert!(short.warns(at(131)), "the next is warned of at once");
    }

    /// A pass that finds the pool short warns again where the keeper last
    /// warned of it a minute ago or more: a failure that no pass saw end,
    /// as where requests use the pool, does not keep a later outage quiet.
    /// The warning is recorded as it is logged, as the pass ends, so that
    /// the next is a minute after it (ADR 0136).
    #[tokio::test(flavor = "current_thread")]
    async fn a_pass_that_finds_the_pool_short_a_minute_after_the_last_warning_warns_again() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let pool = refusing(2).await;
        let logged = crate::database::tests::Logged::of("platform::resources");
        let short = Shortfall::default();
        let earlier = tokio::time::Instant::now()
            .checked_sub(Duration::from_secs(61))
            .expect("the clock has run for 61 seconds");
        assert!(short.warns(earlier), "a failure begins, and is warned of");
        let started = tokio::time::Instant::now();

        keep("DATABASE_URL", &pool, 2, &short)
            .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
            .await;

        let lines = logged.take();
        assert_eq!(lines.len(), 1, "{lines:#?}");
        assert!(
            lines[0].starts_with("WARN")
                && lines[0].contains("held=0")
                && lines[0].contains("holds fewer connections than it keeps open"),
            "{lines:#?}"
        );
        // The pass waits 100 ms for a connection before it finds the pool
        // short: half of that tells its end from its start.
        let recorded = warned(&short).expect("the warning is recorded");
        assert!(
            recorded >= started + Duration::from_millis(50),
            "recorded {:?} into the pass",
            recorded.duration_since(started)
        );
    }

    /// A pass that finds the pool short 10 seconds after the keeper last
    /// warned of it, as it did again a minute into the failure, logs nothing
    /// at `INFO` or above, and keeps that warning's record (ADR 0136).
    #[tokio::test(flavor = "current_thread")]
    async fn a_pass_that_finds_the_pool_short_within_a_minute_of_the_last_warning_does_not_warn() {
        use tracing_subscriber::layer::SubscriberExt as _;

        let pool = refusing(2).await;
        let logged = crate::database::tests::Logged::of("platform::resources");
        let short = Shortfall::default();
        let now = tokio::time::Instant::now();
        let ago = |seconds| {
            now.checked_sub(Duration::from_secs(seconds))
                .expect("the clock has run for 70 seconds")
        };
        assert!(short.warns(ago(70)), "a failure begins, and is warned of");
        assert!(short.warns(ago(10)), "a minute on, it is warned of again");

        keep("DATABASE_URL", &pool, 2, &short)
            .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
            .await;

        let lines = logged.take();
        assert!(lines.is_empty(), "{lines:#?}");
        assert_eq!(warned(&short), Some(ago(10)), "the warning stands");
        assert!(
            !short.ends(tokio::time::Instant::now()),
            "the pass found the pool short a moment ago"
        );
    }

    // In a module named after the service it needs, which CI selects it by
    // (xtask/src/integrations.rs).
    mod postgres {
        use std::{
            num::NonZeroU32,
            sync::atomic::{AtomicBool, AtomicU64, Ordering},
        };

        use sqlx::{AssertSqlSafe, Connection, PgConnection, postgres::PgPoolOptions};
        use tokio::{
            net::{
                TcpStream,
                tcp::{OwnedReadHalf, OwnedWriteHalf},
            },
            time::Instant,
        };
        use tracing_subscriber::layer::SubscriberExt as _;
        use uuid::Uuid;

        use super::*;
        use crate::database::{Retiring, tests::Logged};

        /// `url`, with `parameters` added to its query.
        fn with(url: &str, parameters: &str) -> String {
            let separator = if url.contains('?') { '&' } else { '?' };
            format!("{url}{separator}{parameters}")
        }

        /// The process ids of the sessions that `filter`, a condition on
        /// `pg_stat_activity` with `$1` for `value`, picks, once `until` holds
        /// of them, or after 20 seconds.
        async fn sessions_until(
            observer: &mut PgConnection,
            filter: &str,
            value: &str,
            until: impl Fn(&[i32]) -> bool,
        ) -> Vec<i32> {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            let query = format!("SELECT pid FROM pg_stat_activity WHERE {filter} ORDER BY pid");
            loop {
                // The filters are this module's own.
                let pids: Vec<i32> = sqlx::query_scalar(AssertSqlSafe(query.as_str()))
                    .bind(value)
                    .fetch_all(&mut *observer)
                    .await
                    .expect("Postgres answers");
                if until(&pids) || tokio::time::Instant::now() >= deadline {
                    return pids;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        /// What `logged` holds, once `until` holds of it, or at `deadline`.
        async fn logged_until(
            logged: &Logged,
            until: impl Fn(&[String]) -> bool,
            deadline: Instant,
        ) -> Vec<String> {
            let mut lines = Vec::new();
            loop {
                lines.extend(logged.take());
                if until(&lines) || Instant::now() >= deadline {
                    return lines;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }

        /// How many idle connections of the pool of `variable` the keeper
        /// said that it closed, in `lines`.
        fn closed(lines: &[String], variable: &str) -> u32 {
            let of_it = format!("pool={variable:?}");
            let counts = lines.iter().filter(|line| line.contains(&of_it));
            counts
                .filter_map(|line| {
                    line.split_once(" closed=")?
                        .1
                        .split(' ')
                        .next()?
                        .parse::<u32>()
                        .ok()
                })
                .sum()
        }

        /// One pass of the keeper, without its logs: how many idle
        /// connections it closed, and whether it then held its minimum.
        async fn pass(pool: &PgPool, minimum: u32) -> (u32, bool) {
            let closed = database::close_unanswering(pool).await.closed;
            (closed, database::open_minimum(pool, minimum).await.is_ok())
        }

        /// Ends the sessions named `name`, and waits until they are gone.
        async fn end(observer: &mut PgConnection, name: &str) {
            sqlx::query(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1",
            )
            .bind(name)
            .execute(&mut *observer)
            .await
            .expect("Postgres ends them");
            sessions_until(observer, "application_name = $1", name, <[i32]>::is_empty).await;
        }

        /// The pools of `serve` hold their minimum from the start, and again
        /// soon after Postgres ends their connections, as when it restarts or
        /// fails over; those of the other commands open none (ADR 0136).
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pool_holds_its_minimum_from_the_start_and_after_postgres_ends_its_connections() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let name = format!("keeps-open-{}", Uuid::new_v4().simple());
            let named = with(&url, &format!("application_name={name}"));
            let vars = [
                ("DATABASE_URL", named.as_str()),
                ("DATABASE_MAX_CONNECTIONS", "5"),
                ("DATABASE_MIN_CONNECTIONS", "3"),
            ];
            let mut observer = PgConnection::connect(&url).await.expect("Postgres answers");
            let by_name = "application_name = $1";

            let once = Resources::connect(&config(&vars), false, Opening::OnFirstUse)
                .await
                .expect("it starts");
            once.open_minimums().await.expect("none to open");
            let open = sessions_until(&mut observer, by_name, &name, <[i32]>::is_empty).await;
            assert!(
                open.is_empty(),
                "a command that runs once keeps none open: {open:?}"
            );
            drop(once);

            let resources = Resources::connect(&config(&vars), false, Opening::KeepMinimum)
                .await
                .expect("it starts");
            resources
                .open_minimums()
                .await
                .expect("Postgres takes them");
            let first = sessions_until(&mut observer, by_name, &name, |open| open.len() == 3).await;
            assert_eq!(first.len(), 3, "open as it starts: {first:?}");

            let keeping = tokio::spawn(resources.keep_minimums_every(Duration::from_millis(100)));
            sqlx::query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = $1")
                .bind(&name)
                .execute(&mut observer)
                .await
                .expect("Postgres ends them");
            let replaced =
                |open: &[i32]| open.len() == 3 && !open.iter().any(|pid| first.contains(pid));
            let again = sessions_until(&mut observer, by_name, &name, replaced).await;
            keeping.abort();
            assert!(
                replaced(&again),
                "open again after Postgres ended {first:?}: {again:?}"
            );
        }

        /// A role, or else a database, of its own, whose connections Postgres
        /// limits. A limit on a database binds no superuser, as CI connects,
        /// so there a role of its own is limited; elsewhere, where the role
        /// may create no other, a database. Removed once it is dropped, even
        /// by a test that fails first.
        struct Limited {
            admin: PgConnection,
            name: String,
            /// A URL that connects as the role, or to the database.
            url: String,
            /// `ROLE` or `DATABASE`.
            kind: &'static str,
            /// Picks its sessions in `pg_stat_activity`, with `$1` for its
            /// name.
            of_it: &'static str,
            removed: bool,
        }

        impl Limited {
            /// One of which Postgres takes `limit` connections at most, or
            /// any number with -1.
            async fn to(limit: i32) -> Self {
                let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
                let name = format!("limited_{}", Uuid::new_v4().simple());
                let mut admin = PgConnection::connect(&url).await.expect("Postgres answers");
                let superuser: bool = sqlx::query_scalar(
                    "SELECT rolsuper FROM pg_roles WHERE rolname = current_user",
                )
                .fetch_one(&mut admin)
                .await
                .expect("Postgres answers");
                let (kind, create, url, of_it) = if superuser {
                    (
                        "ROLE",
                        format!(
                            "CREATE ROLE {name} LOGIN PASSWORD 'bento' CONNECTION LIMIT {limit}"
                        ),
                        with(&url, &format!("user={name}&password=bento")),
                        "usename = $1",
                    )
                } else {
                    (
                        "DATABASE",
                        format!("CREATE DATABASE {name} CONNECTION LIMIT {limit}"),
                        with(&url, &format!("dbname={name}")),
                        "datname = $1",
                    )
                };
                // The name is made here.
                sqlx::raw_sql(AssertSqlSafe(create))
                    .execute(&mut admin)
                    .await
                    .expect("a limit");
                Self {
                    admin,
                    name,
                    url,
                    kind,
                    of_it,
                    removed: false,
                }
            }

            /// Has Postgres take `limit` connections at most from now on, or
            /// any number with -1. Those open stay open.
            async fn limit(&mut self, limit: i32) {
                let (kind, name) = (self.kind, &self.name);
                // The name is made here.
                sqlx::raw_sql(AssertSqlSafe(format!(
                    "ALTER {kind} {name} CONNECTION LIMIT {limit}"
                )))
                .execute(&mut self.admin)
                .await
                .expect("a new limit");
            }

            /// Ends each of its sessions, as Postgres does as it restarts.
            async fn end_sessions(&mut self) {
                let query = format!(
                    "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE {}",
                    self.of_it
                );
                // The filter is this module's own.
                sqlx::query(AssertSqlSafe(query.as_str()))
                    .bind(&self.name)
                    .execute(&mut self.admin)
                    .await
                    .expect("Postgres ends them");
            }

            /// The process ids of its sessions, once `until` holds of them,
            /// or after 20 seconds.
            async fn sessions_until(&mut self, until: impl Fn(&[i32]) -> bool) -> Vec<i32> {
                let (of_it, name) = (self.of_it, self.name.as_str());
                sessions_until(&mut self.admin, of_it, name, until).await
            }

            /// Waits until none of its sessions is left.
            async fn unused(&mut self) {
                self.sessions_until(<[i32]>::is_empty).await;
            }

            async fn remove(mut self) {
                self.unused().await;
                // The name is made here.
                sqlx::raw_sql(AssertSqlSafe(self.removal()))
                    .execute(&mut self.admin)
                    .await
                    .expect("the limit goes");
                self.removed = true;
            }

            /// What removes it, its sessions ended.
            fn removal(&self) -> String {
                let (kind, name) = (self.kind, &self.name);
                match kind {
                    "DATABASE" => format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"),
                    _ => format!("DROP ROLE IF EXISTS {name}"),
                }
            }
        }

        /// A test that fails before [`Limited::remove`] leaves no role or
        /// database behind. On a thread and a runtime of its own: this one
        /// may be a runtime's, whose tasks wait meanwhile.
        impl Drop for Limited {
            fn drop(&mut self) {
                if self.removed {
                    return;
                }
                let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
                let (of_it, name, removal) = (self.of_it, self.name.clone(), self.removal());
                let removing = std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("a runtime");
                    runtime.block_on(async {
                        let mut admin =
                            PgConnection::connect(&url).await.expect("Postgres answers");
                        let end = format!(
                            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE {of_it}"
                        );
                        // The filter and the name are this module's own.
                        sqlx::query(AssertSqlSafe(end.as_str()))
                            .bind(&name)
                            .execute(&mut admin)
                            .await
                            .expect("Postgres ends them");
                        sessions_until(&mut admin, of_it, &name, <[i32]>::is_empty).await;
                        sqlx::raw_sql(AssertSqlSafe(removal))
                            .execute(&mut admin)
                            .await
                            .expect("the limit goes");
                    });
                });
                // Already failing: what this adds would hide why.
                let _ = removing.join();
            }
        }

        /// After Postgres has ended a pool's connections and taken none for
        /// a while, as while it restarts or fails over, the pool answers as
        /// soon as Postgres takes connections again, and holds its minimum
        /// again within one pass of the keeper, which warned once that it
        /// could not, in the 12 seconds, under a minute, that Postgres took
        /// none, and says once that it does (ADR 0136).
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pool_answers_at_once_and_soon_holds_its_minimum_once_postgres_takes_connections_again()
         {
            let mut limited = Limited::to(-1).await;
            let vars = [
                ("DATABASE_URL", limited.url.as_str()),
                ("DATABASE_MAX_CONNECTIONS", "3"),
            ];
            let resources = Resources::connect(&config(&vars), false, Opening::KeepMinimum)
                .await
                .expect("it starts");
            resources
                .open_minimums()
                .await
                .expect("Postgres takes them");
            let logged = Logged::of("platform::resources");
            let keeping = tokio::spawn(
                resources
                    .keep_minimums_every(Duration::from_millis(100))
                    .with_subscriber(tracing_subscriber::registry().with(logged.clone())),
            );

            // Postgres ends them, and takes none for 12 seconds: long enough
            // for sqlx, were it to try again, to wait 10 seconds between two
            // tries.
            limited.limit(0).await;
            limited.end_sessions().await;
            tokio::time::sleep(Duration::from_secs(12)).await;
            let during = logged.take();
            limited.limit(-1).await;
            let lifted = Instant::now();

            let answered =
                tokio::time::timeout(Duration::from_secs(3), resources.check_databases()).await;
            let answered_after = lifted.elapsed();
            let deadline = lifted + Duration::from_secs(5);
            let open = limited
                .sessions_until(|open| open.len() == 3 || Instant::now() >= deadline)
                .await;
            let open_after = lifted.elapsed();
            let after = logged_until(&logged, |lines| !lines.is_empty(), deadline).await;
            keeping.abort();
            drop(resources);
            limited.remove().await;

            assert!(
                matches!(answered, Ok(Ok(()))) && open.len() == 3,
                "within 3 s of Postgres taking connections again, the pool answers: \
                 {answered:?} after {answered_after:?}; within 5 s, it holds its minimum: \
                 {} of 3 open after {open_after:?}",
                open.len()
            );
            // Those that a pass asked as Postgres ended them, sqlx closes as
            // they come back: the keeper does not count them.
            let (warned, others): (Vec<_>, Vec<_>) =
                during.iter().partition(|line| line.starts_with("WARN"));
            assert!(
                matches!(&warned[..], [line] if line.contains("held=0 minimum=3"))
                    && others.iter().all(|line| line.contains(" closed="))
                    && closed(&during, "DATABASE_URL") <= 3,
                "while Postgres takes none, the keeper says which it closed, and warns once: \
                 {during:#?}"
            );
            assert!(
                matches!(&after[..], [line] if line.starts_with("INFO")
                    && line.contains("holds the connections that it keeps open again")),
                "once Postgres takes them, it says once that the pool holds them: {after:#?}"
            );
        }

        /// Where Postgres takes fewer connections than a pool keeps open, the
        /// start stops, and says which pool, how many it opened, and what to
        /// set; with a minimum that fits, it starts.
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_start_stops_where_postgres_takes_fewer_connections_than_a_pool_keeps_open() {
            let mut limit = Limited::to(2).await;
            let url = limit.url.clone();
            let start = |minimum: &'static str| {
                let vars = [
                    ("DATABASE_URL", url.as_str()),
                    ("DATABASE_MIN_CONNECTIONS", minimum),
                ];
                async move {
                    // Its checks hold two connections at once.
                    let resources = Resources::connect(&config(&vars), false, Opening::KeepMinimum)
                        .await
                        .expect("its checks pass");
                    resources
                        .open_minimums()
                        .await
                        .map_err(|err| err.to_string())
                }
            };

            let refused = start("4").await;
            limit.unused().await;
            let started = start("2").await;
            limit.remove().await;

            assert_eq!(
                refused,
                Err(
                    "the pool of DATABASE_URL opened 2 of the 4 connections that it keeps open, \
                     then: pool timed out while waiting for an open connection. Let the database \
                     take more connections, or have the pool keep fewer open with \
                     DATABASE_MIN_CONNECTIONS"
                        .to_owned()
                )
            );
            assert_eq!(started, Ok(()));
        }

        /// Waits until each connection of `pool` is idle: one given back goes
        /// back in a task of sqlx's. Fails after 2 seconds.
        async fn idle(pool: &PgPool) {
            idle_but(pool, 0).await;
        }

        /// Waits until each connection of `pool` but `busy` of them is idle.
        /// Fails after 2 seconds.
        async fn idle_but(pool: &PgPool, busy: u32) {
            let deadline = Instant::now() + Duration::from_secs(2);
            while u32::try_from(pool.num_idle()).ok().map(|idle| idle + busy) != Some(pool.size()) {
                assert!(
                    Instant::now() < deadline,
                    "{} of the pool's {} connections idle after 2 s, {busy} of them busy",
                    pool.num_idle(),
                    pool.size()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        /// How many of `n` requests at once get a connection of `pool` that
        /// answers, each holding it until all have tried, as the pool lets
        /// each wait for one.
        async fn lent_at_once(pool: &PgPool, n: usize) -> usize {
            let mut tries = JoinSet::new();
            for _ in 0..n {
                let pool = pool.clone();
                tries.spawn(async move {
                    let mut connection = pool.acquire().await.ok()?;
                    let answer = sqlx::query("SELECT 1").execute(&mut *connection).await;
                    answer.ok().map(|_| connection)
                });
            }
            let lent = tries.join_all().await;
            lent.iter().flatten().count()
        }

        /// The keeper tops a pool up to its minimum, in use or not, and
        /// closes none that answers, past its minimum or not; a pool without
        /// a minimum, it leaves to its requests.
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn the_keeper_tops_a_pool_up_to_its_minimum_in_use_or_not_and_closes_none() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let size = NonZeroU32::new(4).expect("4 is not 0");
            let lazy = database::pool(&url, size, 0).expect("a pool");
            assert_eq!(pass(&lazy, 0).await, (0, true));
            assert_eq!(lazy.size(), 0);

            let pool = database::pool(&url, size, 3).expect("a pool");
            assert_eq!(pool.size(), 0, "it opens none by itself");
            let in_use = pool.acquire().await.expect("a connection");
            assert_eq!(pass(&pool, 3).await, (0, true));
            assert_eq!(pool.size(), 3, "in use, it is topped up");
            drop(in_use);
            idle(&pool).await;
            assert_eq!(pass(&pool, 3).await, (0, true));
            assert_eq!(pool.size(), 3, "it opens none past its minimum");
            // Each that it asked goes back in a task: until then, a request
            // would open another.
            idle(&pool).await;

            let four: Vec<_> = [
                pool.acquire().await,
                pool.acquire().await,
                pool.acquire().await,
                pool.acquire().await,
            ]
            .into_iter()
            .map(|connection| connection.expect("a connection"))
            .collect();
            drop(four);
            idle(&pool).await;
            assert_eq!(pass(&pool, 3).await, (0, true));
            assert_eq!(pool.size(), 4, "it closes none that answers");
        }

        /// In one pass, the keeper closes the idle connections that Postgres
        /// ended, as it does when it restarts or fails over, opens others in
        /// their place, and says how many it closed.
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn one_pass_replaces_the_connections_that_postgres_ended_and_says_so() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let name = format!("ended-{}", Uuid::new_v4().simple());
            let named = with(&url, &format!("application_name={name}"));
            let size = NonZeroU32::new(4).expect("4 is not 0");
            let pool = database::pool(&named, size, 3).expect("a pool");
            let mut observer = PgConnection::connect(&url).await.expect("Postgres answers");
            let by_name = "application_name = $1";
            database::open_minimum(&pool, 3)
                .await
                .expect("Postgres takes them");
            let first = sessions_until(&mut observer, by_name, &name, |open| open.len() == 3).await;
            idle(&pool).await;
            end(&mut observer, &name).await;

            let logged = Logged::of("platform::resources");
            keep("DATABASE_URL", &pool, 3, &Shortfall::default())
                .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
                .await;
            let held = pool.size();
            let replaced =
                |open: &[i32]| open.len() == 3 && !open.iter().any(|pid| first.contains(pid));
            let open = sessions_until(&mut observer, by_name, &name, replaced).await;

            assert_eq!(held, 3, "as the pass ends");
            assert!(replaced(&open), "{first:?}, then {open:?}");
            let lines = logged.take();
            assert!(
                matches!(&lines[..], [line] if line.starts_with("INFO"))
                    && closed(&lines, "DATABASE_URL") == 3,
                "{lines:#?}"
            );
        }

        /// The connections of a pool that keeps a minimum are opened
        /// together, and reach their lifetime together: the keeper's passes
        /// close them one at a time, apart, as they give them back, and open
        /// another in each one's place at once, so that the pool is short of
        /// one at most, and never for longer than a pass (ADR 0136). Here,
        /// they live for two seconds, and are closed half a second apart:
        /// all three before the first opened in their place has lived its
        /// time, and is closed in turn.
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn connections_that_have_lived_their_time_are_replaced_one_at_a_time() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let name = format!("lived-{}", Uuid::new_v4().simple());
            let named = with(&url, &format!("application_name={name}"));
            let size = NonZeroU32::new(4).expect("4 is not 0");
            let apart = Duration::from_millis(500);
            let lifetime = Duration::from_secs(2);
            let retiring = Retiring::new(lifetime, apart);
            let sessions = OwnSessions::default();
            let pool = database::pool_retiring(&named, size, 3, retiring, &sessions);
            let pool = pool.expect("a pool");
            let mut observer = PgConnection::connect(&url).await.expect("Postgres answers");
            let by_name = "application_name = $1";
            database::open_minimum(&pool, 3)
                .await
                .expect("Postgres takes them");
            let first = sessions_until(&mut observer, by_name, &name, |open| open.len() == 3).await;
            idle(&pool).await;

            tokio::time::sleep(lifetime + Duration::from_millis(100)).await;
            let began = Instant::now();
            let (mut passes, mut closed_after) = (Vec::new(), Vec::new());
            while closed_after.len() < 3 && began.elapsed() < Duration::from_secs(3) {
                passes.push((pass(&pool, 3).await, pool.size()));
                let open = sessions_until(&mut observer, by_name, &name, |_| true).await;
                let gone = first.iter().filter(|pid| !open.contains(pid)).count();
                closed_after.resize(gone, began.elapsed());
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            assert!(
                passes.iter().all(|kept| *kept == ((0, true), 3)),
                "each pass held the minimum as it ended: {passes:?}"
            );
            assert_eq!(closed_after.len(), 3, "each closed: {closed_after:?}");
            assert!(
                closed_after
                    .windows(2)
                    .all(|two| two[1] - two[0] >= apart - Duration::from_millis(100)),
                "closed apart: {closed_after:?}"
            );
        }

        /// Opening fails where the pool holds fewer than its minimum as it
        /// ends, though each connection opened: here, each closes as it goes
        /// back, as one does that has lived its time. The keeper then warns,
        /// rather than say that the pool holds its minimum again.
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn opening_fails_where_the_pool_holds_fewer_than_its_minimum_as_it_ends() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let size = NonZeroU32::new(3).expect("3 is not 0");
            let at_once = Retiring::new(Duration::ZERO, Duration::ZERO);
            let sessions = OwnSessions::default();
            let pool = database::pool_retiring(&url, size, 3, at_once, &sessions);
            let pool = pool.expect("a pool");

            let (asked, pass) = database::open_minimum_closing(&pool, 3, false).await;

            assert_eq!(asked, database::Asked::default(), "none was idle");
            assert!(
                matches!(pass, Pass::Short(0, _)),
                "each closed as it went back: {pass:?}"
            );
            assert_eq!(pool.size(), 0);
        }

        /// A request takes a place that frees up before the keeper does, and
        /// opens a connection there itself where none is idle. A pass that
        /// waits for a place behind such requests, in a pool that stays in
        /// use, gives up while the pool holds its minimum all the same: that
        /// is no failure, but no answer of Postgres's either, since sqlx
        /// counts a place from before its connection opens (ADR 0136). On one
        /// thread, so that the request runs only once the test waits.
        #[tokio::test(flavor = "current_thread")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pass_that_waits_behind_requests_that_open_what_is_missing_cannot_tell() {
            use std::{future::poll_fn, pin::pin, task::Poll};

            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let pool = PgPoolOptions::new()
                .max_connections(2)
                .acquire_timeout(Duration::from_millis(500))
                .connect_lazy(&url)
                .expect("a pool");
            let held = pool.acquire().await.expect("a connection");
            let closing = pool.acquire().await.expect("another");
            // A request that waits for a place, as in a flood.
            let (opened, opened_rx) = tokio::sync::oneshot::channel();
            let (done, done_rx) = tokio::sync::oneshot::channel::<()>();
            let request = tokio::spawn({
                let pool = pool.clone();
                async move {
                    let connection = pool.acquire().await.expect("the place that frees up");
                    let _ = opened.send(());
                    let _ = done_rx.await;
                    drop(connection);
                }
            });
            tokio::task::yield_now().await;

            // As one closes that has lived its time, the request, which
            // waited first, takes its place; it runs only once this task
            // waits, so the pass finds the pool short, and waits behind it.
            closing.close().await.expect("it closes");
            let mut keeping = pin!(database::open_minimum_closing(&pool, 2, false));
            let waits = poll_fn(|context| Poll::Ready(keeping.as_mut().poll(context).is_pending()));
            assert!(waits.await, "the pass waits for a place");
            opened_rx.await.expect("the request opened a connection");
            let (asked, pass) = keeping.await;
            let size = pool.size();
            let _ = done.send(());
            request.await.expect("the request ends");
            drop(held);

            assert_eq!(asked, database::Asked::default(), "none was idle");
            assert_eq!(size, 2, "the pool held its minimum");
            assert!(
                matches!(pass, Pass::Unknown(2, Some(sqlx::Error::PoolTimedOut))),
                "{pass:?}"
            );
        }

        /// A pass of the keeper on a runtime that a flood keeps busy, whose
        /// tasks wait to run for longer than the pool waits for an answer,
        /// closes no connection that answers: the time of each question
        /// starts as it is asked (ADR 0136). Here, the pool waits a second,
        /// and each turn of the runtime a second and a half.
        #[test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        fn a_busy_runtime_has_the_keeper_close_no_connection_that_answers() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let name = format!("busy-{}", Uuid::new_v4().simple());
            let named = with(&url, &format!("application_name={name}"));
            let by_name = "application_name = $1";
            let (pool, mut observer, first) = runtime.block_on(async {
                // As `database::pool` makes one that keeps a minimum, but
                // waits a second.
                let pool = PgPoolOptions::new()
                    .max_connections(3)
                    .acquire_timeout(Duration::from_secs(1))
                    .idle_timeout(None)
                    .connect_lazy(&named)
                    .expect("a pool");
                let mut observer = PgConnection::connect(&url).await.expect("Postgres answers");
                database::open_minimum(&pool, 3)
                    .await
                    .expect("Postgres takes them");
                let first =
                    sessions_until(&mut observer, by_name, &name, |open| open.len() == 3).await;
                idle(&pool).await;
                (pool, observer, first)
            });

            // The runtime is away as soon as the pass has spawned what asks
            // each connection, before that runs.
            let pass = database::close_unanswering(&pool);
            let asked = on_a_busy_runtime(&runtime, Duration::from_millis(1500), pass);
            let open = runtime.block_on(sessions_until(&mut observer, by_name, &name, |open| {
                open == first
            }));

            assert_eq!(
                asked,
                database::Asked {
                    answered: 3,
                    closed: 0
                },
                "each answered"
            );
            assert_eq!(open, first, "none was closed");
        }

        /// After Postgres ends the idle connections of a pool in use, as when
        /// it restarts or fails over while requests come, one pass of the
        /// keeper closes them, says so once, and opens others in their
        /// place, and sqlx logs nothing at `INFO` or above (ADR 0136).
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn after_a_restart_while_in_use_a_pass_says_once_what_it_closed() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let name = format!("restart-{}", Uuid::new_v4().simple());
            let named = with(&url, &format!("application_name={name}"));
            let size = NonZeroU32::new(6).expect("6 is not 0");
            let pool = database::pool(&named, size, 6).expect("a pool");
            database::open_minimum(&pool, 6)
                .await
                .expect("Postgres takes them");
            idle(&pool).await;
            let mut in_flight = pool.acquire().await.expect("a connection");
            let busy: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *in_flight)
                .await
                .expect("Postgres answers");
            let broken = pool.acquire().await.expect("a connection");
            broken.close().await.expect("it closes");
            idle_but(&pool, 1).await;
            let mut observer = PgConnection::connect(&url).await.expect("Postgres answers");
            sqlx::query(
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
                 WHERE application_name = $1 AND pid <> $2",
            )
            .bind(&name)
            .bind(busy)
            .execute(&mut observer)
            .await
            .expect("Postgres ends them");
            let by_name = "application_name = $1";
            sessions_until(&mut observer, by_name, &name, |open| open == [busy]).await;

            let (keeper, sqlx) = (Logged::of("platform::resources"), Logged::of("sqlx"));
            let subscriber = tracing_subscriber::registry()
                .with(keeper.clone())
                .with(sqlx.clone());
            keep("DATABASE_URL", &pool, 6, &Shortfall::default())
                .with_subscriber(subscriber)
                .await;
            let held = (pool.size(), pool.num_idle());
            drop(in_flight);

            let lines = sqlx.take();
            assert!(lines.is_empty(), "sqlx logged {lines:#?}");
            let lines = keeper.take();
            assert!(
                matches!(&lines[..], [line] if line.starts_with("INFO"))
                    && closed(&lines, "DATABASE_URL") == 4,
                "{lines:#?}"
            );
            assert_eq!(held, (6, 5), "the pass opened 5 in their place");
        }

        /// A pass of the keeper that waits for more than 2 seconds to open a
        /// connection, as when Postgres takes connections again 3 seconds
        /// into it, has sqlx warn once that it waited, as sqlx does of every
        /// such wait, a request's too; the keeper says only what it closed
        /// (ADR 0136).
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pass_that_waits_over_2_seconds_to_open_one_has_sqlx_warn_once() {
            let mut limited = Limited::to(-1).await;
            let size = NonZeroU32::new(3).expect("3 is not 0");
            let pool = database::pool(&limited.url, size, 3).expect("a pool");
            database::open_minimum(&pool, 3)
                .await
                .expect("Postgres takes them");
            idle(&pool).await;
            limited.limit(0).await;
            limited.end_sessions().await;
            limited.unused().await;

            let (keeper, sqlx) = (Logged::of("platform::resources"), Logged::of("sqlx"));
            let subscriber = tracing_subscriber::registry()
                .with(keeper.clone())
                .with(sqlx.clone());
            let lifting = async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                limited.limit(-1).await;
            };
            let short = Shortfall::default();
            tokio::join!(
                keep("DATABASE_URL", &pool, 3, &short).with_subscriber(subscriber),
                lifting,
            );
            let held = pool.size();
            pool.close().await;
            limited.remove().await;

            let lines = keeper.take();
            assert!(
                matches!(&lines[..], [line] if line.starts_with("INFO"))
                    && closed(&lines, "DATABASE_URL") == 3,
                "{lines:#?}"
            );
            let lines = sqlx.take();
            assert!(
                matches!(&lines[..], [line] if line.starts_with("WARN") && line.contains(
                    "acquired connection, but time to acquire exceeded slow threshold"
                )),
                "{lines:#?}"
            );
            assert_eq!(held, 3);
        }

        /// Carries connections to the Postgres at a URL until it is cut: then
        /// those open carry nothing more, either way, ever, though it holds
        /// each open, as a network does that a partition cuts in two, or a
        /// failover whose old primary vanished; and a new one waits until it
        /// heals, then is carried, as to the new primary at the same address.
        /// It ends with the test's runtime.
        struct Relay {
            /// The URL, through the relay.
            url: String,
            /// Whether new connections wait.
            cut: Arc<AtomicBool>,
            /// How many times it was cut: a connection opened before the
            /// last carries nothing more.
            cuts: Arc<AtomicU64>,
        }

        impl Relay {
            async fn to(url: &str) -> Self {
                let mut relayed = reqwest::Url::parse(url).expect("a URL");
                let postgres = format!(
                    "{}:{}",
                    relayed.host_str().expect("a host"),
                    relayed.port().unwrap_or(5432)
                );
                let server = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
                let port = server.local_addr().expect("its address").port();
                relayed.set_host(Some("127.0.0.1")).expect("a host");
                relayed.set_port(Some(port)).expect("a port");
                let cut = Arc::new(AtomicBool::new(false));
                let cuts = Arc::new(AtomicU64::new(0));
                let (cutting, counting) = (Arc::clone(&cut), Arc::clone(&cuts));
                tokio::spawn(async move {
                    loop {
                        let (client, _) = server.accept().await.expect("a client");
                        let (cut, cuts) = (Arc::clone(&cutting), Arc::clone(&counting));
                        let postgres = postgres.clone();
                        tokio::spawn(async move {
                            held(&cut).await;
                            let before = cuts.load(Ordering::SeqCst);
                            let postgres = TcpStream::connect(postgres)
                                .await
                                .expect("Postgres answers");
                            let (from_client, to_client) = client.into_split();
                            let (from_postgres, to_postgres) = postgres.into_split();
                            tokio::join!(
                                carry(from_client, to_postgres, &cuts, before),
                                carry(from_postgres, to_client, &cuts, before),
                            );
                        });
                    }
                });
                Self {
                    url: relayed.into(),
                    cut,
                    cuts,
                }
            }

            fn cut(&self) {
                self.cut.store(true, Ordering::SeqCst);
                self.cuts.fetch_add(1, Ordering::SeqCst);
            }

            fn heal(&self) {
                self.cut.store(false, Ordering::SeqCst);
            }

            /// Holds each new connection open, unforwarded, until it heals:
            /// those open already carry on.
            fn hold_new(&self) {
                self.cut.store(true, Ordering::SeqCst);
            }
        }

        /// Waits for as long as the relay is cut.
        async fn held(cut: &AtomicBool) {
            while cut.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        /// Carries what `from` sends to `to`, until either end closes, or
        /// the relay is cut again after `before` cuts: then nothing more.
        async fn carry(
            mut from: OwnedReadHalf,
            mut to: OwnedWriteHalf,
            cuts: &AtomicU64,
            before: u64,
        ) {
            let mut buffer = vec![0; 8192];
            while let Ok(read @ 1..) = from.read(&mut buffer).await {
                if cuts.load(Ordering::SeqCst) != before {
                    std::future::pending::<()>().await;
                }
                if to.write_all(&buffer[..read]).await.is_err() {
                    return;
                }
            }
            // The other end may be gone already.
            to.shutdown().await.ok();
        }

        /// A failure of the keeper's that began, and was warned of, `ago`.
        fn failing_since(ago: Duration) -> Shortfall {
            let short = Shortfall::default();
            let then = tokio::time::Instant::now()
                .checked_sub(ago)
                .expect("the clock has run that long");
            assert!(short.warns(then), "a failure begins, and is warned of");
            short
        }

        /// A pass in which the one idle connection of a pool answers, while
        /// a request's connection, which Postgres never gets, fills the
        /// pool's other place, ends no failure: the pool counts its minimum
        /// of 2, but holds one connection (ADR 0136). Behind a relay that
        /// carries the pool's first connection, and holds each later one
        /// open, unforwarded; on one thread, so that the request runs only
        /// once the pass waits for the idle connection's answer.
        #[tokio::test(flavor = "current_thread")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pass_that_ends_with_fewer_idle_connections_than_its_minimum_ends_no_failure() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let near = Relay::to(&url).await;
            let pool = PgPoolOptions::new()
                .max_connections(3)
                .acquire_timeout(Duration::from_secs(30))
                .connect_lazy(&near.url)
                .expect("a pool");
            database::open_minimum(&pool, 1)
                .await
                .expect("Postgres takes it");
            idle(&pool).await;
            near.hold_new();
            let short = failing_since(Duration::from_secs(10));
            let logged = Logged::of("platform::resources");
            // None is idle as it runs, so it opens one, which the relay holds.
            let request = tokio::spawn({
                let pool = pool.clone();
                async move { pool.acquire().await.map(drop) }
            });

            keep("DATABASE_URL", &pool, 2, &short)
                .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
                .await;
            let counted = (pool.size(), pool.num_idle());
            request.abort();

            assert_eq!(counted, (2, 1), "the request's place, and one idle");
            let lines = logged.take();
            assert!(lines.is_empty(), "{lines:#?}");
            assert!(
                short.ends(tokio::time::Instant::now()),
                "the failure stands"
            );
        }

        /// A pass in which a request holds one of a pool's connections, so
        /// that the keeper asks none of the idle ones, ends no failure,
        /// though the pool has its minimum idle: each answered as it was
        /// given back, before the pass, and the network has carried nothing
        /// since, as in a partition (ADR 0136).
        #[tokio::test(flavor = "current_thread")]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pass_that_asks_none_of_the_idle_connections_ends_no_failure() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let far = Relay::to(&url).await;
            let pool = PgPoolOptions::new()
                .max_connections(3)
                .acquire_timeout(Duration::from_secs(30))
                .connect_lazy(&far.url)
                .expect("a pool");
            database::open_minimum(&pool, 3)
                .await
                .expect("Postgres takes them");
            idle(&pool).await;
            let in_use = pool.acquire().await.expect("a connection");
            far.cut();
            let short = failing_since(Duration::from_secs(10));
            let logged = Logged::of("platform::resources");

            keep("DATABASE_URL", &pool, 2, &short)
                .with_subscriber(tracing_subscriber::registry().with(logged.clone()))
                .await;
            let counted = (pool.size(), pool.num_idle());
            drop(in_use.detach());

            assert_eq!(counted, (3, 2), "one in use, two idle");
            let lines = logged.take();
            assert!(lines.is_empty(), "{lines:#?}");
            assert!(
                short.ends(tokio::time::Instant::now()),
                "the failure stands"
            );
        }

        /// A pool cut off from Postgres, as by a network partition, finds
        /// within one wait of 5 seconds, however many idle connections it
        /// has, that they give no answer, and holds up no other pool's
        /// keeper meanwhile (ADR 0136).
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pool_cut_off_from_postgres_finds_out_within_seconds_and_holds_up_no_other() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let far = Relay::to(&url).await;
            let name = format!("near-{}", Uuid::new_v4().simple());
            let near = with(&url, &format!("application_name={name}"));
            let vars = [
                ("DATABASE_URL", far.url.as_str()),
                ("DATABASE_MAX_CONNECTIONS", "6"),
                ("ORDERS_DATABASE_URL", near.as_str()),
                ("ORDERS_DATABASE_MAX_CONNECTIONS", "3"),
            ];
            let mut observer = PgConnection::connect(&url).await.expect("Postgres answers");
            let by_name = "application_name = $1";
            let resources = Resources::connect(&config(&vars), false, Opening::KeepMinimum)
                .await
                .expect("it starts");
            resources
                .open_minimums()
                .await
                .expect("Postgres takes them");
            let first = sessions_until(&mut observer, by_name, &name, |open| open.len() == 3).await;
            // None is on its way back, which sqlx would wait for without end.
            for module in ["files", "orders"] {
                idle(
                    resources
                        .module(module)
                        .expect("a module")
                        .database
                        .writer()
                        .pool(),
                )
                .await;
            }

            far.cut();
            let cut = Instant::now();
            end(&mut observer, &name).await;
            let logged = Logged::of("platform::resources");
            let keeping = tokio::spawn(
                resources
                    .keep_minimums_every(Duration::from_millis(100))
                    .with_subscriber(tracing_subscriber::registry().with(logged.clone())),
            );
            let replaced =
                |open: &[i32]| open.len() == 3 && !open.iter().any(|pid| first.contains(pid));
            let again = sessions_until(&mut observer, by_name, &name, replaced).await;
            let near_after = cut.elapsed();
            let found = |lines: &[String]| closed(lines, "DATABASE_URL") == 6;
            let lines = logged_until(&logged, found, cut + Duration::from_secs(10)).await;
            let far_after = cut.elapsed();
            keeping.abort();

            assert!(
                replaced(&again) && near_after < Duration::from_secs(2),
                "the other pool opened 3 again within 2 s: {again:?} after {near_after:?}"
            );
            assert!(
                found(&lines) && far_after < Duration::from_secs(7),
                "the pool cut off closed its 6 within 7 s: after {far_after:?}, {lines:#?}"
            );
        }

        /// A pool in use, and short of its minimum, as after a request found
        /// a connection broken, whose network stops carrying anything, as in
        /// a partition, or a failover whose old primary vanished, lends each
        /// of its free places again within 10 seconds of the network
        /// carrying new connections: what a pass of the keeper took from it
        /// meanwhile, it closed or gave back, and holds no more (ADR 0136).
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_pool_in_use_lends_every_free_place_soon_after_a_partition() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let far = Relay::to(&url).await;
            let size = NonZeroU32::new(6).expect("6 is not 0");
            let pool = database::pool(&far.url, size, 6).expect("a pool");
            database::open_minimum(&pool, 6)
                .await
                .expect("Postgres takes them");
            idle(&pool).await;
            // A request that the partition holds up, and a connection gone,
            // as one that a request found broken.
            let in_flight = pool.acquire().await.expect("a connection");
            let broken = pool.acquire().await.expect("a connection");
            broken.close().await.expect("it closes");
            idle_but(&pool, 1).await;

            far.cut();
            keep("DATABASE_URL", &pool, 6, &Shortfall::default()).await;
            far.heal();
            let healed = Instant::now();
            let keeping = tokio::spawn({
                let pool = pool.clone();
                async move {
                    let short = Shortfall::default();
                    loop {
                        tokio::time::sleep(KEEP_EVERY).await;
                        keep("DATABASE_URL", &pool, 6, &short).await;
                    }
                }
            });
            let deadline = healed + Duration::from_secs(10);
            while (pool.size(), pool.num_idle()) != (6, 5) && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let (held, after) = ((pool.size(), pool.num_idle()), healed.elapsed());
            let lent = lent_at_once(&pool, 5).await;
            keeping.abort();
            drop(in_flight);

            assert_eq!(
                lent, 5,
                "within 10 s of the network carrying new connections, the pool lends its 5 \
                 free places at once: it held (size, idle) {held:?} after {after:?}"
            );
        }

        /// While a pool opens a connection to keep its minimum, as the keeper
        /// has it do, however long that takes, requests take its idle ones:
        /// they would otherwise open their own, and fail where Postgres takes
        /// no more, or where a flood leaves no time to open one.
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn requests_take_the_idle_connections_while_a_pool_opens_another() {
            let limit = Limited::to(2).await;
            let size = NonZeroU32::new(4).expect("4 is not 0");
            let pool = database::pool(&limit.url, size, 3).expect("a pool");
            let two = [pool.acquire().await, pool.acquire().await];
            drop(two.map(|connection| connection.expect("a connection")));
            idle(&pool).await;

            let opening = tokio::spawn({
                let pool = pool.clone();
                async move { database::open_minimum(&pool, 3).await }
            });
            // Postgres refuses a third, and sqlx tries again for 5 seconds.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while (pool.size(), pool.num_idle()) != (3, 2) && tokio::time::Instant::now() < deadline
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let (size, idle) = (pool.size(), pool.num_idle());
            let lent = tokio::time::timeout(Duration::from_secs(1), pool.acquire()).await;
            let lent = lent.map(|connection| connection.map(drop));
            let opened = opening.await.expect("it ends");
            pool.close().await;
            limit.remove().await;

            assert_eq!(
                (size, idle),
                (3, 2),
                "the pool opens a third, and lends the two meanwhile"
            );
            assert!(matches!(lent, Ok(Ok(()))), "a request takes one: {lent:?}");
            assert!(
                matches!(opened, Err((2, sqlx::Error::PoolTimedOut))),
                "{opened:?}"
            );
        }

        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_database_at_another_isolation_level_stops_the_start() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let at = |level: &str| {
                let separator = if url.contains('?') { '&' } else { '?' };
                let level = level.replace(' ', "%5C%20");
                format!("{url}{separator}options=-c%20default_transaction_isolation%3D{level}")
            };

            for level in ["read committed", "read uncommitted"] {
                assert_eq!(refusal(&[("DATABASE_URL", &at(level))], false).await, None);
            }
            // Each database is checked, one that is only read from too.
            for (variable, level) in [
                ("DATABASE_URL", "repeatable read"),
                ("ORDERS_DATABASE_URL", "serializable"),
                ("DATABASE_READ_URL", "repeatable read"),
            ] {
                let vars = [("DATABASE_URL", url.as_str()), (variable, &at(level))];

                let refusal = refusal(&vars, false).await.expect(variable);

                let says =
                    format!("{variable} names a database that runs transactions at {level:?}");
                assert!(refusal.starts_with(&says), "{refusal}");
            }
        }
    }

    // As above.
    mod redis {
        use uuid::Uuid;

        use super::*;

        /// A caller's next request may reach another instance than the one
        /// that served their write.
        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        async fn instances_that_share_the_central_cache_share_callers_windows() {
            let instance = || {
                resources(&[
                    ("DATABASE_URL", "postgres://central/app"),
                    ("DATABASE_READ_URL", "postgres://replica/app"),
                    ("CACHE_URL", "redis://localhost:6379"),
                ])
                .unwrap()
                .read_your_writes()
                .expect("windows, with a replica")
            };
            let (one, other) = (instance(), instance());
            let (ada, grace) = (Uuid::new_v4(), Uuid::new_v4());

            one.wrote(ada).await;

            assert!(other.must_read_writer(ada).await);
            // Were the cache not read, hers would seem open too.
            assert!(!other.must_read_writer(grace).await);
        }
    }

    #[tokio::test]
    async fn without_a_cache_server_there_is_none_apart() {
        let resources = resources(&[("DATABASE_URL", "postgres://central/app")]).unwrap();

        assert!(resources.cache_server_apart("orders").unwrap().is_none());
    }

    #[tokio::test]
    async fn an_unusable_url_names_its_variable() {
        for (variable, url) in [
            ("FILES_DATABASE_READ_URL", "not a url"),
            ("FILES_CACHE_URL", "http://not-redis"),
        ] {
            let err = resources(&[("DATABASE_URL", "postgres://central/app"), (variable, url)])
                .err()
                .expect("an unusable URL");

            assert!(
                err.to_string()
                    .starts_with(&format!("{variable} is not a usable URL")),
                "{err}"
            );
        }
    }
}
