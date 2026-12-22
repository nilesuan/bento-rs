//! Each module's database and cache, connected.

use std::{
    collections::{BTreeMap, HashMap},
    error::Error as StdError,
    num::NonZeroU32,
    sync::Arc,
    time::Duration,
};

use redis::aio::ConnectionManager;
use sqlx::PgPool;

use crate::{
    cache::{self, Cache, MemoryCache, Namespaced, RedisCache},
    config::{Config, Endpoint},
    database::{self, Database, ReadYourWrites},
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
/// module shares one pool of the central database.
pub struct Resources {
    modules: BTreeMap<String, ModuleResources>,
    /// Each distinct pool, with the variable that first named its URL.
    pools: Vec<(String, PgPool)>,
    /// Each distinct cache connection, likewise.
    caches: Vec<(String, ConnectionManager)>,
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
    #[error("no module named {0:?} was configured")]
    UnknownModule(String),
}

impl Resources {
    /// Sets up every module's database and cache, then checks that every
    /// database answers. Caches are not checked: see
    /// [`check_caches`](Self::check_caches).
    pub async fn connect(config: &Config) -> Result<Self, ResourceError> {
        let resources = Self::new(config)?;
        resources.check_databases().await?;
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
        let window = config.database.read_your_writes;
        let replica = config
            .modules
            .values()
            .any(|module| module.database.reader.url != module.database.writer.url);
        if replica && !window.is_zero() {
            connections.resources.read_your_writes = Some(connections.read_your_writes(
                config.cache.as_ref().map(|endpoints| &endpoints.writer),
                window,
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

    /// Checks that every database answers, writers and readers, each
    /// once. The server cannot work without them. The error names the
    /// variable of the first that does not answer.
    pub async fn check_databases(&self) -> Result<(), ResourceError> {
        for (variable, pool) in &self.pools {
            database::ping(pool)
                .await
                .map_err(|err| unavailable(variable, err))?;
        }
        Ok(())
    }

    /// Checks that every cache server answers, each once. The server works
    /// without them: a cache that does not answer costs time, as the
    /// adapters that use it fall back to their source, but fails nothing.
    pub async fn check_caches(&self) -> Result<(), ResourceError> {
        for (variable, connection) in &self.caches {
            cache::ping_redis(connection)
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
    caches: HashMap<String, ConnectionManager>,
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
        self.resources
            .pools
            .push((endpoint.variable.clone(), pool.clone()));
        Ok(pool)
    }

    fn cache(&mut self, endpoint: &Endpoint) -> Result<ConnectionManager, ResourceError> {
        if let Some(connection) = self.caches.get(&endpoint.url) {
            return Ok(connection.clone());
        }
        let connection =
            cache::redis_connection(&endpoint.url).map_err(|err| ResourceError::InvalidUrl {
                variable: endpoint.variable.clone(),
                cause: err.into(),
            })?;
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

fn unavailable(variable: &str, err: impl StdError + Send + Sync + 'static) -> ResourceError {
    ResourceError::Unavailable {
        variable: variable.to_owned(),
        cause: err.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources(vars: &[(&str, &str)]) -> Result<Resources, ResourceError> {
        let vars: HashMap<&str, &str> = vars.iter().copied().collect();
        let config = Config::from_lookup(&["orders", "files"], |name| match name {
            "AUTH_JWT_SECRET" => Some("a-secret-of-at-least-thirty-two-bytes".to_owned()),
            _ => vars.get(name).map(|value| (*value).to_owned()),
        })
        .expect("a valid configuration");
        Resources::new(&config)
    }

    fn variables<T>(list: &[(String, T)]) -> Vec<&str> {
        let mut variables: Vec<&str> = list.iter().map(|(name, _)| name.as_str()).collect();
        variables.sort_unstable();
        variables
    }

    #[tokio::test]
    async fn modules_share_one_pool_of_the_central_database_by_default() {
        let resources = resources(&[("DATABASE_URL", "postgres://central/app")]).unwrap();

        assert_eq!(variables(&resources.pools), ["DATABASE_URL"]);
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
            variables(&resources.pools),
            ["FILES_DATABASE_URL", "ORDERS_DATABASE_URL"]
        );
        assert_eq!(
            variables(&resources.caches),
            ["CACHE_URL", "FILES_CACHE_URL"]
        );
        let cache_server = |module| resources.module(module).unwrap().cache_server;
        assert!(cache_server("orders").is_some() && cache_server("files").is_some());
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

        assert_eq!(
            variables(&without.caches),
            ["FILES_CACHE_URL", "ORDERS_CACHE_URL"]
        );
        assert_eq!(
            variables(&with.caches),
            ["CACHE_URL", "FILES_CACHE_URL", "ORDERS_CACHE_URL"],
            "the central server's writer, never its replica"
        );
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
