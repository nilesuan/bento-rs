//! Each module's database and cache, connected.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error as StdError,
    num::NonZeroU32,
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
    config::{Config, Endpoint},
    database::{self, Database, Lending, ReadYourWrites},
};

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
    pub cache_server: Option<RedisCache>,
}

/// Every module's database and cache, as [`Config::modules`] says. There
/// is one pool for each distinct database URL and one connection for each
/// distinct cache URL, however many modules use it, so by default every
/// module shares one pool of the central database. What must not share the
/// cache's connection asks for one apart:
/// [`cache_server_apart`](Self::cache_server_apart).
pub struct Resources {
    modules: BTreeMap<String, ModuleResources>,
    /// The writer of each module's cache server, for the modules that have
    /// one.
    cache_servers: BTreeMap<String, Endpoint>,
    /// Each distinct pool, with its URL and the variable that first named it.
    pools: Vec<(Endpoint, PgPool)>,
    /// Each distinct cache connection, with the variable that first named its
    /// URL.
    caches: Vec<(String, RedisConnection)>,
    /// Where callers' windows of read-your-writes are kept: see
    /// [`read_your_writes`](Self::read_your_writes).
    read_your_writes: Option<ReadYourWrites>,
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
         that, for the database or for the role that has another"
    )]
    Isolation { variable: String, level: String },
    #[error("no module named {0:?} was configured")]
    UnknownModule(String),
}

impl Resources {
    /// Sets up every module's database and cache, then checks that every
    /// database answers, and runs transactions at `READ COMMITTED` by
    /// default, and that no connection pooler in front of one could mix up its
    /// clients' statements, or, where this process `migrates`, stands in the
    /// way of that. Caches are not checked: see
    /// [`check_caches`](Self::check_caches).
    pub async fn connect(config: &Config, migrates: bool) -> Result<Self, ResourceError> {
        let resources = Self::new(config)?;
        for (endpoint, pool) in &resources.pools {
            let variable = &endpoint.variable;
            // Each module's migrations run on its writer.
            let mut writers = config
                .modules
                .values()
                .map(|module| &module.database.writer);
            let migrates_here = migrates && writers.any(|writer| writer.url == endpoint.url);

            match database::lending(pool).await {
                Err(err) => return Err(unavailable(variable, err)),
                Ok(Lending::MixedStatements) => {
                    return Err(ResourceError::MixesStatements(variable.clone()));
                }
                Ok(Lending::Transactions) if migrates_here => {
                    return Err(ResourceError::MigratesThroughAPooler(variable.clone()));
                }
                Ok(Lending::Transactions | Lending::Sessions) => {}
            }
            let level = database::default_isolation(pool)
                .await
                .map_err(|err| unavailable(variable, err))?;
            // Postgres runs the second as the first.
            if !matches!(level.as_str(), "read committed" | "read uncommitted") {
                return Err(ResourceError::Isolation {
                    variable: variable.clone(),
                    level,
                });
            }
        }
        Ok(resources)
    }

    /// Sets up every module's database and cache without connecting: each
    /// pool and connection connects on first use.
    pub fn new(config: &Config) -> Result<Self, ResourceError> {
        let mut connections = Connections {
            max_connections: config.database.max_connections,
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
        for (name, module) in &config.modules {
            let database = Database::new(
                connections.pool(&module.database.writer)?,
                connections.pool(&module.database.reader)?,
            );
            let (cache, cache_server): (Arc<dyn Cache>, _) = match &module.cache {
                None => (Arc::new(MemoryCache::default()), None),
                Some(endpoints) => {
                    let writer = connections.cache(&endpoints.writer)?;
                    let redis = RedisCache::new(
                        &endpoints.writer.variable,
                        writer.clone(),
                        connections.cache(&endpoints.reader)?,
                    );
                    let server =
                        RedisCache::new(&endpoints.writer.variable, writer.clone(), writer);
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

    /// Where callers' windows of read-your-writes are kept, for `server` to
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

    /// The cache server of the module called `name`, on its writer alone,
    /// as [`ModuleResources::cache_server`] is, but over a connection of its
    /// own, made on first use, and with a [`RedisCache::PAUSE`] of its own.
    /// Each call makes another. `None` without a cache server.
    ///
    /// For what may send the server far more commands than the modules do,
    /// such as the counts of requests: on the connection they share, a
    /// module's commands would wait behind all of those, and one of those
    /// that got no answer in time would fail the module's commands too, for
    /// a pause. It lives on a thread of its own too, which no flood of
    /// requests keeps busy ([`redis_connection_apart`]).
    pub fn cache_server_apart(&self, name: &str) -> Result<Option<RedisCache>, ResourceError> {
        if !self.modules.contains_key(name) {
            return Err(ResourceError::UnknownModule(name.to_owned()));
        }
        self.cache_servers
            .get(name)
            .map(|writer| {
                let connection = cache_connection(writer, redis_connection_apart)?;
                Ok(RedisCache::new(
                    &writer.variable,
                    connection.clone(),
                    connection,
                ))
            })
            .transpose()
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

/// Builds [`Resources`], making each pool and connection once per URL.
struct Connections {
    max_connections: NonZeroU32,
    pools: HashMap<String, PgPool>,
    caches: HashMap<String, RedisConnection>,
    resources: Resources,
}

impl Connections {
    fn pool(&mut self, endpoint: &Endpoint) -> Result<PgPool, ResourceError> {
        if let Some(pool) = self.pools.get(&endpoint.url) {
            return Ok(pool.clone());
        }
        let pool = database::pool(&endpoint.url, self.max_connections).map_err(|err| {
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

fn unavailable(variable: &str, err: impl StdError + Send + Sync + 'static) -> ResourceError {
    ResourceError::Unavailable {
        variable: variable.to_owned(),
        cause: err.into(),
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::pooler::{Lend, Names, pooler};

    use super::*;

    fn config(vars: &[(&str, &str)]) -> Config {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        Config::from_lookup(&["orders", "files"], |name| match name {
            "AUTH_JWT_SECRET" => Some("a-secret-of-at-least-thirty-two-bytes".to_owned()),
            _ => vars.get(name).map(|value| (*value).to_owned()),
        })
        .expect("a valid configuration")
    }

    fn resources(vars: &[(&str, &str)]) -> Result<Resources, ResourceError> {
        Resources::new(&config(vars))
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
        // database, read and written there, as ORDERS_DATABASE_URL says.
        assert_eq!(
            databases(&resources),
            ["FILES_DATABASE_URL", "ORDERS_DATABASE_URL"]
        );
        assert_eq!(caches(&resources), ["CACHE_URL", "FILES_CACHE_URL"]);
        let cache_server = |module| resources.module(module).unwrap().cache_server;
        assert!(cache_server("orders").is_some() && cache_server("files").is_some());
    }

    /// What stops the start with these variables, if anything does.
    async fn refusal(vars: &[(&str, &str)], migrates: bool) -> Option<String> {
        let connected = Resources::connect(&config(vars), migrates).await;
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

        let vars = [
            ("DATABASE_URL", postgres.as_str()),
            ("ORDERS_DATABASE_URL", &lending),
        ];
        let refusal = refusal(&vars, true)
            .await
            .expect("no session to migrate in");
        assert!(
            refusal.starts_with("ORDERS_DATABASE_URL names a connection pooler that lends"),
            "{refusal}"
        );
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

    // In a module named after the service it needs, which CI selects it by
    // (xtask/src/integrations.rs).
    mod postgres {
        use super::*;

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

        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        async fn a_cache_server_apart_has_a_connection_of_its_own() {
            let resources = resources(&[
                ("DATABASE_URL", "postgres://central/app"),
                ("CACHE_URL", "redis://localhost:6379"),
            ])
            .unwrap();
            // The server numbers the connections that it accepts.
            let connection = async |server: &RedisCache| {
                let mut id = ::redis::cmd("CLIENT");
                id.arg("ID");
                server.command::<i64>(id).await.unwrap()
            };
            let shared = |module| resources.module(module).unwrap().cache_server.unwrap();
            let apart = || resources.cache_server_apart("orders").unwrap().unwrap();
            let (one, other) = (apart(), apart());

            let modules = connection(&shared("orders")).await;
            assert_eq!(connection(&shared("files")).await, modules);
            let first = connection(&one).await;
            assert_eq!(connection(&one).await, first, "kept between commands");
            let second = connection(&other).await;

            assert_ne!(first, modules);
            assert_ne!(second, modules);
            assert_ne!(first, second);
        }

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

        /// It lives on a thread of its own, so what keeps the runtime that
        /// asks it busy holds it up no more than the counts of a flood.
        #[tokio::test]
        #[ignore = "needs Valkey or Redis on localhost:6379 (docker compose up -d); run with --include-ignored"]
        async fn a_busy_runtime_holds_up_no_cache_server_apart() {
            let resources = resources(&[
                ("DATABASE_URL", "postgres://central/app"),
                ("CACHE_URL", "redis://localhost:6379"),
            ])
            .unwrap();
            let apart = resources.cache_server_apart("orders").unwrap().unwrap();

            let busy = async { std::thread::sleep(RedisCache::TIMEOUT * 2) };
            let (answer, ()) = tokio::join!(apart.command::<String>(::redis::cmd("PING")), busy);

            assert_eq!(answer.unwrap(), "PONG");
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
