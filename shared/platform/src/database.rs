//! Postgres: a module's database, pools, and the migration runner.

use std::{mem, num::NonZeroU32, time::Duration};

use kernel::{
    AppError, Author, Change, ChangeFilter, Direction, Page, PageRequest, TimeAndId, Timestamp,
};
use sqlx::{
    Decode, Encode, PgConnection, PgPool, Postgres, QueryBuilder, Type,
    encode::IsNull,
    error::BoxDynError,
    migrate::{MigrateError, Migrator},
    postgres::{PgArgumentBuffer, PgPoolOptions, PgTypeInfo, PgValueFormat, PgValueRef},
    types::Uuid,
};
use time::{OffsetDateTime, macros::format_description};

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

/// The advisory lock that a process holds while it migrates a database, so
/// that processes that migrate at once take turns ([`migrate`]). Its key is
/// `bentomig` in ASCII, above every key of sqlx's own lock, `0x3d32ad9e`
/// times a CRC-32 of the database's name, so the two never collide.
/// `pg_locks` shows it as the advisory lock whose `classid` is 1650814580
/// and `objid` 1869441383.
pub const MIGRATION_LOCK: i64 = i64::from_be_bytes(*b"bentomig");

/// How long a process that waits for [`MIGRATION_LOCK`] waits between two
/// tries.
const MIGRATION_LOCK_RETRY: Duration = Duration::from_millis(100);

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
/// On an error, the connection is closed rather than returned to the pool:
/// sqlx keeps its own lock when a migration fails, and Postgres frees a
/// session's locks only when the session ends.
///
/// Await it rather than spawn it: the compiler cannot show that its future
/// is `Send`, as for any `Migrator::run` on a connection.
pub async fn migrate(pool: &PgPool, migrators: &[&Migrator]) -> Result<(), MigrateError> {
    let mut connection = pool.acquire().await?;
    let migrated = migrate_in_turn(&mut connection, migrators).await;
    if migrated.is_err() {
        // The session ends with the connection, whether or not it closes
        // cleanly: the error that matters is the migration's.
        let _ = connection.close().await;
    }
    migrated
}

/// [`migrate`], on the connection that takes [`MIGRATION_LOCK`].
async fn migrate_in_turn(
    connection: &mut PgConnection,
    migrators: &[&Migrator],
) -> Result<(), MigrateError> {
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

/// Takes [`MIGRATION_LOCK`] on `connection`, trying it until it is free.
async fn take_migration_lock(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    let mut waiting = false;
    while !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock($1)")
        .bind(MIGRATION_LOCK)
        .fetch_one(&mut *connection)
        .await?
    {
        if !waiting {
            tracing::info!("another process is migrating this database; waiting for it to finish");
            waiting = true;
        }
        tokio::time::sleep(MIGRATION_LOCK_RETRY).await;
    }
    Ok(())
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
            .push_bind(PgTimestamp::from(position.time))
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
    pool: &PgPool,
    table: &'static str,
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
}
