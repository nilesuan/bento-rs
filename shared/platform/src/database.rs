//! Postgres: a module's database, pools, and the migration runner.

use std::{num::NonZeroU32, time::Duration};

use kernel::{AppError, Author, Change, ChangeFilter, Direction, Page, PageRequest, TimeAndId};
use sqlx::{
    PgConnection, PgPool, Postgres, QueryBuilder,
    migrate::{MigrateError, Migrator},
    postgres::PgPoolOptions,
    types::{
        Uuid,
        chrono::{DateTime, Utc},
    },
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
pub fn pool(url: &str, max_connections: NonZeroU32) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(max_connections.get())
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
        query
            .push(if filtered { " AND (" } else { " WHERE (" })
            .push(format_args!("{time}, {id}) {operator} ("))
            .push_bind(position.time)
            .push(", ")
            .push_bind(position.id)
            .push(")");
    }
    query
        .push(format_args!(
            " ORDER BY {time} {order}, {id} {order} LIMIT "
        ))
        .push_bind(i64::from(page.fetch()));
    Ok(())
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
    let mut query =
        QueryBuilder::<Postgres>::new(format!("INSERT INTO {table} ({CHANGE_COLUMNS}) VALUES ("));
    query
        .separated(", ")
        .push_bind(change.id)
        .push_bind(change.at)
        .push_bind(change.by.kind())
        .push_bind(change.by.id())
        .push_bind(change.action.as_str())
        .push_bind(change.resource.as_str())
        .push_bind(change.related.as_deref())
        .push_bind(change.principal);
    query.push(")");
    query
        .build()
        .execute(conn)
        .await
        .map_err(AppError::internal)?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct ChangeRow {
    id: Uuid,
    changed_at: DateTime<Utc>,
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
    pool: &PgPool,
    table: &'static str,
    filter: &ChangeFilter,
    page: &PageRequest,
) -> Result<Page<Change>, AppError> {
    let mut query = QueryBuilder::<Postgres>::new(format!("SELECT {CHANGE_COLUMNS} FROM {table}"));
    let mut filtered = false;
    let mut and = |query: &mut QueryBuilder<Postgres>| {
        query.push(if filtered { " AND " } else { " WHERE " });
        filtered = true;
    };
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
        query
            .push("(resource = ")
            .push_bind(resource.clone())
            .push(" OR related = ")
            .push_bind(resource.clone())
            .push(")");
    }
    push_page(&mut query, page, ("changed_at", "id"), filtered)?;
    let rows = query
        .build_query_as::<ChangeRow>()
        .fetch_all(pool)
        .await
        .map_err(AppError::internal)?;
    page.try_page(rows, ChangeRow::into_change, Change::sort_key)
}

#[cfg(test)]
mod tests {
    use kernel::CursorKey as _;
    use uuid::Uuid;

    use super::*;

    fn sql(page: &PageRequest, filtered: bool) -> String {
        let mut query = QueryBuilder::new("SELECT * FROM orders");
        if filtered {
            query.push(" WHERE customer_id = ").push_bind(Uuid::nil());
        }
        push_page(&mut query, page, ("placed_at", "id"), filtered).unwrap();
        query.into_string()
    }

    #[test]
    fn a_page_seeks_past_its_cursor_in_the_direction_it_reads() {
        let epoch = sqlx::types::chrono::DateTime::from_timestamp(0, 0).unwrap();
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
}
