//! Each module's database and cache, connected.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error as StdError,
    future::Future,
    sync::Arc,
    time::Duration,
};

use redis::RedisError;
use sqlx::PgPool;

use crate::{
    cache::{
        Cache, MemoryCache, Namespaced, RedisCache, RedisConnection, ping_redis, redis_connection,
        redis_connection_apart,
    },
    config::{Config, DatabaseEndpoint, Endpoint},
    database::{self, Database, Failing, KEEP_EVERY, Kept, Lending, ReadYourWrites},
};

/// How each pool of [`Resources`] opens its connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// When a query first needs one, and keeps none open: for a command that
    /// does its work once and ends.
    OnFirstUse,
    /// As a query first needs one, and also to keep as many open as its
    /// database's `*_MIN_CONNECTIONS` say, all by default: for `serve` and
    /// `work`, which run on, with [`Resources::open_minimums`] as they start
    /// and [`Resources::keep_minimums`] while they run (ADR 0136).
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
    /// Each distinct pool, with its URL and the variable that names it:
    /// [`Config::databases`].
    pools: Vec<(Endpoint, PgPool)>,
    /// Each distinct cache connection, with the variable that first named its
    /// URL.
    caches: Vec<(String, RedisConnection)>,
    /// Where callers' windows of read-your-writes are kept: see
    /// [`read_your_writes`](Self::read_your_writes).
    read_your_writes: Option<ReadYourWrites>,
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
         with the password and the data, sslmode=require takes any certificate, and \
         sslmode=disable a server without TLS"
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
    /// that. Caches are not checked: see
    /// [`check_caches`](Self::check_caches). The checks take connections of
    /// their own, and leave the pools as they were: see
    /// [`open_minimums`](Self::open_minimums).
    pub async fn connect(
        config: &Config,
        migrates: bool,
        opening: Opening,
    ) -> Result<Self, ResourceError> {
        let resources = Self::new(config, opening)?;
        for (endpoint, pool) in &resources.pools {
            let variable = &endpoint.variable;
            // Each module's migrations run on its writer, whose variable is
            // the one to change. The pool may go by another.
            let mut writers = config
                .modules
                .values()
                .map(|module| &module.database.writer);
            let migrated = writers.find(|writer| migrates && writer.endpoint.url == endpoint.url);

            let (lending, isolation) = database::lending(pool).await.map_err(|err| {
                if database::failed_over_tls(&err) {
                    ResourceError::Unproven {
                        variable: variable.clone(),
                        cause: err.into(),
                    }
                } else {
                    unavailable(variable, err)
                }
            })?;
            match (lending, migrated) {
                (Lending::MixedStatements, _) => {
                    return Err(ResourceError::MixesStatements(variable.clone()));
                }
                (Lending::Transactions, Some(writer)) => {
                    let variable = writer.endpoint.variable.clone();
                    return Err(ResourceError::MigratesThroughAPooler(variable));
                }
                (Lending::Transactions, None) | (Lending::Sessions, _) => {}
            }
            if let Some(level) = isolation {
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
        for (endpoint, pool) in &self.pools {
            database::ping(pool)
                .await
                .map_err(|err| unavailable(&endpoint.variable, err))?;
        }
        Ok(())
    }

    /// Opens the connections that each pool keeps open, one pool after
    /// another, and within a pool one connection after another, each within
    /// the time that a request waits for one: `serve` and `work` call this
    /// as they start, before readiness first says yes, so that a flood
    /// finds them open, even one that leaves no time to open them (ADR 0136).
    /// Without [`Opening::KeepMinimum`], or where a minimum is 0, it opens
    /// none. Fails where Postgres takes no more connections, or is too slow
    /// to open one, naming the pool's variable.
    pub async fn open_minimums(&self) -> Result<(), ResourceError> {
        for (endpoint, pool) in &self.pools {
            database::open_minimum(pool).await.map_err(|(held, err)| {
                ResourceError::BelowMinimum {
                    variable: endpoint.variable.clone(),
                    name: endpoint.variable.trim_end_matches("_URL").to_owned(),
                    held,
                    minimum: pool.options().get_min_connections(),
                    cause: err.into(),
                }
            })?;
        }
        Ok(())
    }

    /// Keeps open, from now on, the connections that each pool keeps open:
    /// every [`KEEP_EVERY`], [`database::keep_minimum`] for each, one after
    /// another. A pool that cannot open them all is logged at `WARN` as that
    /// starts, and at `INFO` once it holds them again: sqlx logs its own
    /// failures at `DEBUG` only. Runs until the process ends; `serve` and
    /// `work` spawn it once they have opened them.
    pub fn keep_minimums(&self) -> impl Future<Output = ()> + Send + 'static {
        self.keep_minimums_every(KEEP_EVERY)
    }

    fn keep_minimums_every(&self, every: Duration) -> impl Future<Output = ()> + Send + 'static {
        let pools: Vec<_> = self
            .pools
            .iter()
            .filter(|(_, pool)| pool.options().get_min_connections() > 0)
            .map(|(endpoint, pool)| (endpoint.variable.clone(), pool.clone(), Failing::default()))
            .collect();
        async move {
            loop {
                tokio::time::sleep(every).await;
                for (variable, pool, short) in &pools {
                    keep(variable, pool, short).await;
                }
            }
        }
    }

    /// How many connections each pool has now. It asks no database, and
    /// waits for nothing.
    pub fn pool_use(&self) -> impl Iterator<Item = PoolUse<'_>> {
        self.pools.iter().map(|(endpoint, pool)| {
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

/// Keeps `pool`'s minimum open, once, and logs what that found: a pool that
/// stays short as that starts and ends, and connections that Postgres ended.
async fn keep(variable: &str, pool: &PgPool, short: &Failing) {
    let minimum = pool.options().get_min_connections();
    let now = tokio::time::Instant::now();
    match database::keep_minimum(pool).await {
        Kept::Held if short.ends(now) => tracing::info!(
            pool = variable,
            minimum,
            "the pool holds the connections that it keeps open again"
        ),
        Kept::Held | Kept::Left => {}
        Kept::Replaced(closed) => tracing::info!(
            pool = variable,
            closed,
            "idle connections of the pool did not answer, as when Postgres restarts or fails \
             over: they are closed, and the pool opens others in their place"
        ),
        Kept::Short(held, err) if short.starts(now) => tracing::warn!(
            pool = variable,
            held,
            minimum,
            error = %err,
            "the pool holds fewer connections than it keeps open, and cannot open more: a flood \
             of requests may fail for want of one until it can (DATABASE_MIN_CONNECTIONS and the \
             like, docs/guides/run-the-image.md)"
        ),
        Kept::Short(held, err) => tracing::debug!(
            pool = variable,
            held,
            minimum,
            error = %err,
            "the pool still cannot open the connections that it keeps open"
        ),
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
        let pool =
            database::pool(&endpoint.url, database.max_connections, minimum).map_err(|err| {
                ResourceError::InvalidUrl {
                    variable: endpoint.variable.clone(),
                    cause: err.into(),
                }
            })?;
        self.pools.insert(endpoint.url.clone(), pool.clone());
        self.resources.pools.push((endpoint.clone(), pool.clone()));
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
    use tokio::{
        io::{AsyncReadExt as _, AsyncWriteExt as _},
        net::TcpListener,
    };

    use crate::{
        cache::tests::{FakeServer, as_a_primary, on_a_busy_runtime},
        testing::pooler::{Lend, Names, pooler},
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
        sorted(pools.map(|(endpoint, _)| endpoint.variable.as_str()))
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
            assert_eq!(size(database.writer()), writer, "{name}");
            assert_eq!(size(database.reader()), reader, "{name}");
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
    #[tokio::test]
    async fn a_busy_runtime_holds_up_no_cache_server() {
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

            let answer = on_a_busy_runtime(command).await;

            assert_eq!(answer.expect("the server's answer"), "value");
        }
    }

    // In a module named after the service it needs, which CI selects it by
    // (xtask/src/integrations.rs).
    mod postgres {
        use std::num::NonZeroU32;

        use sqlx::{AssertSqlSafe, Connection, PgConnection};
        use uuid::Uuid;

        use super::*;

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

        /// The pools of `serve` and `work` hold their minimum from the start,
        /// and again soon after Postgres ends their connections, as when it
        /// restarts or fails over; those of the other commands open none
        /// (ADR 0136).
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
        /// again within one pass of the keeper (ADR 0136).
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
            let keeping = tokio::spawn(resources.keep_minimums_every(Duration::from_millis(100)));

            // Postgres ends them, and takes none for 12 seconds: long enough
            // for sqlx, were it to try again, to wait 10 seconds between two
            // tries.
            limited.limit(0).await;
            limited.end_sessions().await;
            tokio::time::sleep(Duration::from_secs(12)).await;
            limited.limit(-1).await;
            let lifted = tokio::time::Instant::now();

            let answered =
                tokio::time::timeout(Duration::from_secs(3), resources.check_databases()).await;
            let answered_after = lifted.elapsed();
            let deadline = lifted + Duration::from_secs(5);
            let open = limited
                .sessions_until(|open| open.len() == 3 || tokio::time::Instant::now() >= deadline)
                .await;
            let open_after = lifted.elapsed();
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
        /// back in a task of sqlx's.
        async fn idle(pool: &PgPool) {
            for _ in 0..200 {
                if u32::try_from(pool.num_idle()).ok() == Some(pool.size()) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }

        /// The keeper tops a pool up to its minimum, and leaves a pool in
        /// use, one that holds more, and one without a minimum, to their
        /// requests and to sqlx.
        #[tokio::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn the_keeper_tops_up_a_short_pool_and_leaves_a_busy_one_alone() {
            let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
            let size = NonZeroU32::new(4).expect("4 is not 0");
            let lazy = database::pool(&url, size, 0).expect("a pool");
            assert!(matches!(database::keep_minimum(&lazy).await, Kept::Left));
            assert_eq!(lazy.size(), 0);

            let pool = database::pool(&url, size, 2).expect("a pool");
            assert_eq!(pool.size(), 0, "it opens none by itself");
            assert!(matches!(database::keep_minimum(&pool).await, Kept::Held));
            assert_eq!(pool.size(), 2);
            idle(&pool).await;
            assert!(matches!(database::keep_minimum(&pool).await, Kept::Held));
            assert_eq!(pool.size(), 2, "it opens none past its minimum");
            // Each that it asked goes back in a task: until then, a request
            // would open another.
            idle(&pool).await;

            let in_use = pool.acquire().await.expect("a connection");
            assert!(matches!(database::keep_minimum(&pool).await, Kept::Left));
            drop(in_use);
            idle(&pool).await;

            let three: Vec<_> = [
                pool.acquire().await,
                pool.acquire().await,
                pool.acquire().await,
            ]
            .into_iter()
            .map(|connection| connection.expect("a connection"))
            .collect();
            drop(three);
            idle(&pool).await;
            assert_eq!(pool.size(), 3);
            assert!(matches!(database::keep_minimum(&pool).await, Kept::Left));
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
                async move { database::open_minimum(&pool).await }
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
