//! Postgres: a module's database, pools, and the migration runner.

use std::time::Duration;

use sqlx::{
    PgPool,
    migrate::{MigrateError, Migrator},
    postgres::PgPoolOptions,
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
///   the writer otherwise.
///
/// Cloning is cheap: both are handles to shared pools.
#[derive(Debug, Clone)]
pub struct Database {
    writer: PgPool,
    reader: PgPool,
}

impl Database {
    pub fn new(writer: PgPool, reader: PgPool) -> Self {
        Self { writer, reader }
    }

    pub fn writer(&self) -> &PgPool {
        &self.writer
    }

    pub fn reader(&self) -> &PgPool {
        &self.reader
    }
}

/// One pool for both: a database without a replica.
impl From<PgPool> for Database {
    fn from(pool: PgPool) -> Self {
        Self {
            writer: pool.clone(),
            reader: pool,
        }
    }
}

/// A pool for `url` that connects on first use. Fails only if the URL is
/// not a valid connection string; [`ping`] it to know that it answers.
pub fn pool(url: &str, max_connections: u32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy(url)
}

/// Applies each module's pending migrations, in the order given.
///
/// Every module keeps its migration history in its own schema
/// (`<module>._sqlx_migrations`, set in that module's `sqlx.toml`), so the
/// modules' migration versions never collide, in one database or several.
pub async fn migrate(pool: &PgPool, migrators: &[&Migrator]) -> Result<(), MigrateError> {
    for migrator in migrators {
        migrator.run(pool).await?;
    }
    Ok(())
}

/// A cheap round trip, used by the readiness probe.
pub async fn ping(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1").execute(pool).await.map(drop)
}
