//! What only Postgres can show. About `PgTimestamp` (ADR 0058): a time reads
//! back as it was bound, Postgres takes a bound time where `holds` says it
//! holds it, and a stored time reads as chrono read it, in the
//! binary form of a prepared query and in the text form of the simple query
//! protocol, in any session time zone. About `push_page`: next to any cursor
//! that a client can send, it reads the page that the in-memory adapters
//! read. About `migrate`: a process that waits
//! for its turn to migrate lets the process that migrates build an index
//! concurrently, and one whose migration fails leaves no lock held; and
//! one whose session sets `lock_timeout` or `statement_timeout` gives up once
//! the smaller has passed, naming the session that holds the lock. About
//! `migration_status`: it says where each migration stands, by the module's
//! history alone, which it neither changes nor makes, while another process
//! migrates too; and `migrate` fails on just the states said to stop it.
//! About `pool`: a statement waits 2 seconds at most for a lock, unless
//! somebody says otherwise, then leaves its connection to the next; and a
//! migration waits for as long as it says.
//! About `has_migrated`: it tells a module that has migrated from one that
//! has not, or whose first migration failed, whatever the login may do in
//! the module's schema. About `is_busy`: it tells a wait that the pool or
//! Postgres gave up from what Postgres refuses (ADR 0248).
//! Ignored by default, like the contracts' Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{
    fmt,
    num::NonZeroU32,
    sync::{Arc, Mutex, Once},
    time::{Duration, Instant},
};

use kernel::{CursorKey as _, PageRequest, TimeAndId, Timestamp};
use platform::{
    busy::is_busy,
    database::{
        self, LOCK_WAIT, MIGRATION_LOCK, MigrationError, MigrationState, MigrationStatus,
        PgTimestamp, has_migrated, migrate, migration_status, push_page,
    },
};
use sqlx::{
    AssertSqlSafe, ConnectOptions as _, PgConnection, PgPool, QueryBuilder, Row as _,
    SqlSafeStr as _,
    migrate::{
        Migrate as _, MigrateError, Migration,
        MigrationType::{self, ReversibleDown, ReversibleUp, Simple},
        Migrator,
    },
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::layer::SubscriberExt as _;
use uuid::Uuid;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    fn at(seconds: i64, nanos: u32) -> Timestamp {
        Timestamp::from_timestamp(seconds, nanos).expect("a time")
    }

    /// What `sql`, a query of one `timestamptz`, reads as: in binary, then
    /// in text. `None` where the value is refused.
    async fn read(connection: &mut PgConnection, sql: &'static str) -> [Option<Timestamp>; 2] {
        let binary = sqlx::query_scalar::<_, PgTimestamp>(sql)
            .fetch_one(&mut *connection)
            .await;
        let text = sqlx::raw_sql(sql)
            .fetch_one(&mut *connection)
            .await
            .expect("Postgres runs the query")
            .try_get::<PgTimestamp, _>(0);
        [binary, text].map(|read| match read {
            Ok(at) => Some(at.into()),
            Err(sqlx::Error::ColumnDecode { .. }) => None,
            Err(error) => panic!("{sql}: {error}"),
        })
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_time_reads_back_as_it_was_bound(pool: PgPool) {
        #[derive(sqlx::FromRow)]
        struct Times {
            #[sqlx(try_from = "PgTimestamp")]
            at: Timestamp,
            never: Option<PgTimestamp>,
        }

        let cases = [
            (
                at(1_796_809_691, 123_456_789),
                at(1_796_809_691, 123_456_000),
            ),
            // The rest of the fraction is cut toward 2000-01-01.
            (at(946_684_799, 999_999_500), at(946_684_800, 0)),
            // 0000-12-31T23:59:59.999999Z, which Postgres calls 1 BC.
            (
                at(-62_135_596_801, 999_999_000),
                at(-62_135_596_801, 999_999_000),
            ),
            (Timestamp::MAX, Timestamp::MAX.trunc_subsecs(6)),
        ];
        for (bound, read) in cases {
            let times: Times = sqlx::query_as("SELECT $1 AS at, NULL::timestamptz AS never")
                .bind(PgTimestamp::from(bound))
                .fetch_one(&pool)
                .await
                .unwrap();

            assert_eq!(times.at, read, "{bound:?}");
            assert_eq!(times.never, None);
        }
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn postgres_takes_a_bound_time_where_holds_says_it_holds_it(pool: PgPool) {
        // 4714-11-24T00:00:00Z BC, the earliest that Postgres holds, and
        // the microsecond before it.
        let earliest = at(-210_866_803_200, 0);
        let before = at(-210_866_803_201, 999_999_000);

        for bound in [earliest, before, Timestamp::MIN, Timestamp::MAX] {
            let read = sqlx::query_scalar::<_, PgTimestamp>("SELECT $1::timestamptz")
                .bind(PgTimestamp::from(bound))
                .fetch_one(&pool)
                .await;

            assert_eq!(
                read.is_ok(),
                PgTimestamp::holds(bound),
                "{bound:?}: {read:?}"
            );
        }
        assert!(PgTimestamp::holds(earliest) && !PgTimestamp::holds(before));
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_page_next_to_any_cursor_is_the_one_that_is_read_in_memory(pool: PgPool) {
        // 4714-11-24T00:00:00Z BC, the earliest that Postgres holds, and
        // the microsecond before it.
        let earliest = at(-210_866_803_200, 0);
        let before = at(-210_866_803_201, 999_999_000);
        // In the list's order, the newest first.
        let rows = [
            TimeAndId::new(at(1_796_809_691, 0), Uuid::from_u128(1)),
            TimeAndId::new(Timestamp::UNIX_EPOCH, Uuid::from_u128(3)),
            TimeAndId::new(earliest, Uuid::from_u128(1)),
        ];
        sqlx::raw_sql("CREATE TABLE items (at timestamptz NOT NULL, id uuid NOT NULL)")
            .execute(&pool)
            .await
            .unwrap();
        for row in rows {
            sqlx::query("INSERT INTO items (at, id) VALUES ($1, $2)")
                .bind(PgTimestamp::from(row.time))
                .bind(row.id)
                .execute(&pool)
                .await
                .unwrap();
        }

        // Each cursor's time, the rows after it, which are older, and those
        // before it, which are newer: two at most, as each page asks.
        let cases = [
            (Timestamp::MIN, &rows[3..], &rows[1..]),
            (before, &rows[3..], &rows[1..]),
            (earliest, &rows[2..], &rows[..2]),
            (Timestamp::UNIX_EPOCH, &rows[2..], &rows[..2]),
            (Timestamp::MAX, &rows[..2], &rows[..0]),
        ];
        for (time, older, newer) in cases {
            let cursor = TimeAndId::new(time, Uuid::from_u128(2)).to_cursor();
            for (request, expected) in [
                (PageRequest::after(cursor.clone(), 2), older),
                (PageRequest::before(cursor, 2), newer),
            ] {
                let request = request.expect("a page");
                for (sql, filtered) in [
                    ("SELECT at, id FROM items", false),
                    ("SELECT at, id FROM items WHERE id IS NOT NULL", true),
                ] {
                    let mut query = QueryBuilder::new(sql);
                    push_page(&mut query, &request, ("at", "id"), filtered).expect("a page");
                    let read: Vec<TimeAndId> = query
                        .build_query_as::<(PgTimestamp, Uuid)>()
                        .fetch_all(&pool)
                        .await
                        .unwrap_or_else(|error| panic!("{time:?}, {request:?}: {error}"))
                        .into_iter()
                        .map(|(time, id)| TimeAndId::new(time.into(), id))
                        .collect();
                    let page = request.page(read, |row| *row);

                    assert_eq!(page.items(), expected, "{time:?}, {request:?}");
                    assert_eq!(
                        page,
                        request.read(rows, |row| *row).expect("a page"),
                        "{time:?}, {request:?}"
                    );
                }
            }
        }
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_stored_time_reads_as_chrono_read_it(pool: PgPool) {
        let mut connection = pool.acquire().await.unwrap();
        let now = at(1_796_809_691, 123_456_000);
        assert_eq!(
            read(
                &mut connection,
                "SELECT '2026-12-09 09:48:11.123456+00'::timestamptz"
            )
            .await,
            [Some(now); 2]
        );
        assert_eq!(
            read(
                &mut connection,
                "SELECT '2026-12-09 09:48:11+00'::timestamptz"
            )
            .await,
            [Some(at(1_796_809_691, 0)); 2]
        );
        // In text, Postgres writes a year before 1 with `BC`, and one past
        // 9999 with five digits or more, neither of which chrono read.
        assert_eq!(
            read(
                &mut connection,
                "SELECT '0001-12-31 23:59:59.999999+00 BC'::timestamptz"
            )
            .await,
            [Some(at(-62_135_596_801, 999_999_000)), None]
        );
        // Past the year 9999, but in those chrono could hold, up to its
        // latest instant: the latest one.
        assert_eq!(
            read(
                &mut connection,
                "SELECT '10000-01-01 00:00:00+00'::timestamptz"
            )
            .await,
            [Some(Timestamp::MAX), None]
        );
        assert_eq!(
            read(
                &mut connection,
                "SELECT '262142-12-31 23:59:59.999999+00'::timestamptz"
            )
            .await,
            [Some(Timestamp::MAX), None]
        );
        // Past those, and the infinities: refused.
        for sql in [
            "SELECT '262143-01-01 00:00:00+00'::timestamptz",
            "SELECT 'infinity'::timestamptz",
            "SELECT '-infinity'::timestamptz",
        ] {
            assert_eq!(read(&mut connection, sql).await, [None, None], "{sql}");
        }
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn both_protocols_read_the_same_instant_in_the_session_time_zone(pool: PgPool) {
        let mut connection = pool.acquire().await.unwrap();
        sqlx::raw_sql(
            "CREATE TEMP TABLE timestamp_cases AS SELECT
                '2026-12-09 09:48:11+00'::timestamptz AS whole,
                '2026-12-09 09:48:11.123456+00'::timestamptz AS fractional,
                '1900-01-01 00:00:00+00'::timestamptz AS historical",
        )
        .execute(&mut *connection)
        .await
        .unwrap();

        // Postgres writes `+05` in Karachi, `+05:30` in Kolkata, `-03:30` in
        // St. John's, and `-00:30` in the last.
        for set_zone in [
            "SET TIME ZONE 'Asia/Karachi'",
            "SET TIME ZONE 'Asia/Kolkata'",
            "SET TIME ZONE 'America/St_Johns'",
            "SET TIME ZONE INTERVAL '-00:30' HOUR TO MINUTE",
        ] {
            sqlx::raw_sql(set_zone)
                .execute(&mut *connection)
                .await
                .unwrap();
            for (sql, expected) in [
                ("SELECT whole FROM timestamp_cases", at(1_796_809_691, 0)),
                (
                    "SELECT fractional FROM timestamp_cases",
                    at(1_796_809_691, 123_456_000),
                ),
                // In 1900 Karachi, Kolkata and St. John's kept local mean
                // time, whose offset Postgres writes with seconds, as
                // `+04:28:12`, and chrono refused.
                (
                    "SELECT historical FROM timestamp_cases",
                    at(-2_208_988_800, 0),
                ),
            ] {
                assert_eq!(
                    read(&mut connection, sql).await,
                    [Some(expected); 2],
                    "{set_zone}: {sql}"
                );
            }
        }

        // The session is still west of UTC, where a time past the year 9999
        // is written in 9999: the text reads too, as the latest instant, as
        // binary does.
        assert_eq!(
            read(
                &mut connection,
                "SELECT '10000-01-01 00:00:00+00'::timestamptz"
            )
            .await,
            [Some(Timestamp::MAX); 2]
        );
    }

    /// A module's migrations, as `migrate` is given them: one, `sql`.
    fn migrator(sql: &'static str) -> Migrator {
        Migrator::with_migrations(vec![migration(1, "the only one", Simple, sql)])
    }

    /// A migration that runs `sql` in a transaction.
    fn migration(
        version: i64,
        description: &'static str,
        kind: MigrationType,
        sql: &'static str,
    ) -> Migration {
        Migration::new(version, description.into(), kind, sql.into_sql_str(), false)
    }

    /// The table `name`, if there is one.
    async fn table(connection: &mut PgConnection, name: &str) -> Option<String> {
        sqlx::query_scalar("SELECT to_regclass($1)::text")
            .bind(name)
            .fetch_one(connection)
            .await
            .expect("Postgres looks the table up")
    }

    /// How many advisory locks the sessions of this database hold.
    async fn advisory_locks(connection: &mut PgConnection) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted \
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        )
        .fetch_one(connection)
        .await
        .expect("Postgres counts its locks")
    }

    /// Makes a subscriber that listens to what `platform::database` logs at
    /// `INFO`, and keeps none of it, the test binary's global one, the first
    /// time. Each test that migrates calls it before it does. `tracing` works
    /// out once whether anyone listens at a call site, and keeps the answer
    /// for every thread: a test without a subscriber of its own that reached
    /// `migrate`'s line while [`Logged`] was being set up could leave it at
    /// no, and [`Logged`] then missed the line.
    fn listen_to_migrate() {
        static LISTENING: Once = Once::new();
        LISTENING.call_once(|| {
            tracing::subscriber::set_global_default(
                tracing_subscriber::registry().with(
                    tracing_subscriber::filter::Targets::new()
                        .with_target("platform::database", tracing::Level::INFO),
                ),
            )
            .expect("no other global subscriber in this test binary");
            // A call site reached while it was being set asked no one.
            tracing::callsite::rebuild_interest_cache();
        });
    }

    /// What `platform::database` logs at `INFO`, in a future that has it
    /// as its subscriber. A test that uses it calls [`listen_to_migrate`]
    /// first.
    #[derive(Clone, Default)]
    struct Logged(Arc<Mutex<Vec<String>>>);

    impl Logged {
        fn messages(&self) -> Vec<String> {
            self.0.lock().expect("no test panicked holding it").clone()
        }
    }

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Logged {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let metadata = event.metadata();
            if metadata.target() == "platform::database"
                && *metadata.level() == tracing::Level::INFO
            {
                let mut message = Message::default();
                event.record(&mut message);
                self.0
                    .lock()
                    .expect("no test panicked holding it")
                    .push(message.0);
            }
        }
    }

    /// What an event says.
    #[derive(Default)]
    struct Message(String);

    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
            if field.name() == "message" {
                self.0 = format!("{value:?}");
            }
        }
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_process_that_waits_its_turn_to_migrate_lets_an_index_be_built_concurrently(
        pool: PgPool,
    ) {
        listen_to_migrate();
        // Another process migrates: it holds both locks that `migrate`
        // takes, the server's and sqlx's, and builds an index concurrently.
        let mut other = pool.acquire().await.unwrap();
        sqlx::raw_sql("CREATE TABLE indexed (x int)")
            .execute(&mut *other)
            .await
            .unwrap();
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(&mut *other)
            .await
            .unwrap();
        other.lock().await.unwrap();

        let logged = Logged::default();
        let migrators = [&migrator("CREATE TABLE migrated (x int)")];
        let migrating = migrate(&pool, &migrators)
            .with_subscriber(tracing_subscriber::registry().with(logged.clone()));
        let building = async {
            // Longer than `deadlock_timeout`, 1 s by default. A statement
            // that has waited that long for a lock has looked for a deadlock
            // once, found none, and looks no more. Had `migrate` waited so,
            // the build, which waits for that statement's snapshot to end,
            // would find the deadlock, and Postgres would stop the build.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            sqlx::raw_sql("CREATE INDEX CONCURRENTLY indexed_x_idx ON indexed (x)")
                .execute(&mut *other)
                .await
                .expect("the index is built while the process waits its turn");
            let valid: bool = sqlx::query_scalar(
                "SELECT indisvalid FROM pg_index WHERE indexrelid = 'indexed_x_idx'::regclass",
            )
            .fetch_one(&mut *other)
            .await
            .unwrap();
            assert!(valid, "the index was left invalid");
            assert_eq!(
                table(&mut other, "migrated").await,
                None,
                "it migrated while the other process held the locks"
            );

            // The other process is done: this one takes its turn.
            other.unlock().await.unwrap();
            sqlx::query("SELECT pg_advisory_unlock($1)")
                .bind(MIGRATION_LOCK)
                .execute(&mut *other)
                .await
                .unwrap();
        };
        let (migrated, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(migrating, building)
        })
        .await
        .expect("it migrates once the locks are free");
        migrated.unwrap();

        assert_eq!(
            table(&mut other, "migrated").await.as_deref(),
            Some("migrated")
        );
        assert_eq!(advisory_locks(&mut other).await, 0, "a lock is still held");
        // It said that it waited, once, however often it tried.
        assert_eq!(
            logged.messages(),
            ["another process is migrating this database; waiting for it to finish"]
        );
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_migration_that_fails_leaves_no_lock_held(pool: PgPool) {
        listen_to_migrate();
        // A pool that keeps an idle connection for minutes, as the server's
        // do. The test's own closes one within a second, which would free
        // its locks all the same.
        let server = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with((*pool.connect_options()).clone());
        let failed = migrate(&server, &[&migrator("SELECT 1 / 0")]).await;
        assert!(
            matches!(
                failed,
                Err(MigrationError::Migrate(MigrateError::ExecuteMigration(
                    _,
                    1
                )))
            ),
            "{failed:?}"
        );

        // sqlx keeps its lock when a migration fails. Back in the pool, the
        // session would keep it, and every process that migrates would wait
        // for it. Postgres frees a session's locks once the session ends.
        let mut connection = pool.acquire().await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while advisory_locks(&mut connection).await > 0 {
            assert!(Instant::now() < deadline, "a lock is still held");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // Only now: closing its connections frees their locks.
        server.close().await;
    }

    /// The two `int4` values that `pg_locks` shows `MIGRATION_LOCK` with,
    /// as its `classid` and `objid`. A lock taken with these two as its
    /// keys shows them too, with `objsubid` 2 where `MIGRATION_LOCK` has 1,
    /// and does not block it.
    const CLASSID: i32 = 1_650_814_580;
    const OBJID: i32 = 1_869_441_383;

    /// The pid of `connection`'s session.
    async fn pid(connection: &mut PgConnection) -> i32 {
        sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(connection)
            .await
            .expect("Postgres names the session")
    }

    /// Takes `MIGRATION_LOCK` in `connection`'s session, as another process
    /// that migrates does, and keeps it.
    async fn hold_migration_lock(connection: &mut PgConnection) {
        sqlx::query("SELECT pg_advisory_lock($1)")
            .bind(MIGRATION_LOCK)
            .execute(connection)
            .await
            .expect("the lock is free");
    }

    /// Waits until Postgres has ended each session of the test's database
    /// whose `application_name` is `name`.
    async fn no_session_is_left_that(name: &str, connection: &mut PgConnection) {
        for _ in 0..200 {
            let left: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity \
                 WHERE datname = current_database() AND application_name = $1",
            )
            .bind(name)
            .fetch_one(&mut *connection)
            .await
            .expect("Postgres answers");
            if left == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("its connection is still open");
    }

    /// A pool of one connection to the test's database, whose sessions set
    /// `settings`, each as `-c <setting>=<value>` in a URL's `options`.
    fn sessions_that_set(pool: &PgPool, settings: &[(&str, &str)]) -> PgPool {
        PgPoolOptions::new().max_connections(1).connect_lazy_with(
            (*pool.connect_options())
                .clone()
                .options(settings.iter().copied()),
        )
    }

    /// A pool of one connection to the test's database, through
    /// `DATABASE_URL` with `query` added to its query string, such as
    /// `options=-c%20lock_timeout%3D5min`, which sets `lock_timeout` in each
    /// of its sessions.
    fn through_database_url(pool: &PgPool, query: &str) -> PgPool {
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL is set");
        let separator = if url.contains('?') { '&' } else { '?' };
        let options = format!("{url}{separator}{query}")
            .parse::<PgConnectOptions>()
            .expect("a database URL")
            .database(
                pool.connect_options()
                    .get_database()
                    .expect("the test's database"),
            );
        PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with(options)
    }

    /// How long `migrate` takes on `pool` while another session holds
    /// `MIGRATION_LOCK`, and the error that it gives up with.
    async fn give_up_waiting(pool: &PgPool) -> (Duration, String) {
        listen_to_migrate();
        let started = Instant::now();
        let migrated = tokio::time::timeout(
            Duration::from_secs(20),
            migrate(pool, &[&migrator("CREATE TABLE migrated (x int)")]),
        )
        .await
        .expect("it stops waiting once its session's timeout has passed");
        let waited = started.elapsed();
        let error = migrated.expect_err("another session holds the lock");
        (waited, error.to_string())
    }

    /// The pids that `message` names, each as `pid <n>`.
    fn pids_named(message: &str) -> Vec<i32> {
        message
            .match_indices("pid ")
            .filter_map(|(at, word)| {
                let digits: String = message[at + word.len()..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                digits.parse().ok()
            })
            .collect()
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_process_that_waits_longer_than_its_lock_timeout_gives_up_naming_the_holder(
        pool: PgPool,
    ) {
        // Another process migrates, and stays: it holds the lock, and its
        // session goes on. A third session holds the lock on the two `int4`
        // keys that `pg_locks` shows in the same columns, which blocks no
        // one that migrates.
        let mut holder = pool.acquire().await.unwrap();
        sqlx::raw_sql("SET application_name = 'a migration'")
            .execute(&mut *holder)
            .await
            .unwrap();
        hold_migration_lock(&mut holder).await;
        let mut lookalike = pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock($1, $2)")
            .bind(CLASSID)
            .bind(OBJID)
            .execute(&mut *lookalike)
            .await
            .unwrap();

        // Its session sets `lock_timeout` through the URL's `options`, as a
        // deployment can.
        let waiting = through_database_url(
            &pool,
            "application_name=waits&options=-c%20lock_timeout%3D1s",
        );
        let (waited, error) = give_up_waiting(&waiting).await;

        assert!(
            (Duration::from_secs(1)..Duration::from_secs(5)).contains(&waited),
            "it gave up after {waited:?}: {error}"
        );
        assert!(error.contains("lock_timeout"), "{error}");
        let holder_pid = pid(&mut holder).await;
        assert_eq!(pids_named(&error), [holder_pid], "{error}");
        // It names the holder as `pg_stat_activity` shows it: its pid,
        // `application_name` and `backend_start`.
        let started: PgTimestamp =
            sqlx::query_scalar("SELECT backend_start FROM pg_stat_activity WHERE pid = $1")
                .bind(holder_pid)
                .fetch_one(&mut *holder)
                .await
                .unwrap();
        let named = format!(
            "pid {holder_pid} (application_name \"a migration\", backend_start {}) holds the \
             migrations' lock",
            Timestamp::from(started)
        );
        assert!(error.ends_with(&named), "{error}");
        // It closed its connection, as on any other error, and migrated
        // nothing.
        no_session_is_left_that("waits", &mut holder).await;
        assert_eq!(table(&mut holder, "migrated").await, None);
        // Once the others let go, no lock is held: it took none.
        for connection in [&mut holder, &mut lookalike] {
            sqlx::query("SELECT pg_advisory_unlock_all()")
                .execute(&mut **connection)
                .await
                .unwrap();
        }
        assert_eq!(advisory_locks(&mut holder).await, 0, "a lock is still held");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_process_that_waits_longer_than_its_statement_timeout_gives_up_naming_the_holder(
        pool: PgPool,
    ) {
        let mut holder = pool.acquire().await.unwrap();
        hold_migration_lock(&mut holder).await;

        let settings = [("application_name", "waits"), ("statement_timeout", "1s")];
        let waiting = sessions_that_set(&pool, &settings);
        let (waited, error) = give_up_waiting(&waiting).await;

        assert!(
            (Duration::from_secs(1)..Duration::from_secs(5)).contains(&waited),
            "it gave up after {waited:?}: {error}"
        );
        assert!(error.contains("statement_timeout"), "{error}");
        assert_eq!(pids_named(&error), [pid(&mut holder).await], "{error}");
        no_session_is_left_that("waits", &mut holder).await;
        sqlx::query("SELECT pg_advisory_unlock_all()")
            .execute(&mut *holder)
            .await
            .unwrap();
        assert_eq!(advisory_locks(&mut holder).await, 0, "a lock is still held");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn with_both_timeouts_set_the_smaller_one_ends_the_wait(pool: PgPool) {
        let mut holder = pool.acquire().await.unwrap();
        hold_migration_lock(&mut holder).await;

        // The settings, and the one that ends the wait, after 1 s. A
        // timeout of 0 is no timeout: the other one ends the wait.
        let cases = [
            (
                [("lock_timeout", "1s"), ("statement_timeout", "4s")],
                "lock_timeout",
            ),
            (
                [("lock_timeout", "4s"), ("statement_timeout", "1s")],
                "statement_timeout",
            ),
            (
                [("lock_timeout", "0"), ("statement_timeout", "1s")],
                "statement_timeout",
            ),
        ];
        for (settings, ends) in cases {
            let other = if ends == "lock_timeout" {
                "statement_timeout"
            } else {
                "lock_timeout"
            };
            let (waited, error) = give_up_waiting(&sessions_that_set(&pool, &settings)).await;

            assert!(
                (Duration::from_secs(1)..Duration::from_secs(4)).contains(&waited),
                "{settings:?}: it gave up after {waited:?}: {error}"
            );
            assert!(
                error.contains(ends) && !error.contains(other),
                "{settings:?}: {error}"
            );
        }
    }

    /// As `serve` makes its pools, of one connection to the test's database,
    /// with `query` added to the URL.
    fn as_serve(pool: &PgPool, query: &str) -> PgPool {
        let mut url = pool.connect_options().to_url_lossy();
        url.query_pairs_mut()
            .append_pair("application_name", "serve");
        let url = format!("{url}{query}");
        database::pool(&url, NonZeroU32::MIN, 0).expect("a pool")
    }

    /// How long a statement waits for a lock on a new connection of `pool`.
    async fn lock_timeout(pool: &PgPool) -> String {
        let timeout = sqlx::query_scalar("SELECT current_setting('lock_timeout')")
            .fetch_one(pool)
            .await;
        timeout.expect("Postgres answers")
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_session_limits_its_waits_for_a_lock_unless_somebody_has_said_how_long(pool: PgPool) {
        assert_eq!(lock_timeout(&as_serve(&pool, "")).await, "2s");

        // The URL, 0 included, which is for good.
        for (says, expected) in [("7s", "7s"), ("0", "0")] {
            let query = format!("&options=-c%20lock_timeout%3D{says}");
            assert_eq!(lock_timeout(&as_serve(&pool, &query)).await, expected);
        }

        // The database, and the role there.
        let name = pool.connect_options().get_database().map(str::to_owned);
        let name = name.expect("the test's database");
        for on in [
            format!("DATABASE \"{name}\""),
            format!("ROLE CURRENT_USER IN DATABASE \"{name}\""),
        ] {
            for (says, expected) in [
                ("SET lock_timeout = '3s'", "3s"),
                ("SET lock_timeout = 0", "0"),
                ("RESET lock_timeout", "2s"),
            ] {
                // The names are the test's own.
                let alter = AssertSqlSafe(format!("ALTER {on} {says}"));
                sqlx::raw_sql(alter).execute(&pool).await.expect("ALTER");

                let found = lock_timeout(&as_serve(&pool, "")).await;
                assert_eq!(found, expected, "{on} {says}");
            }
        }
    }

    /// Given up on by whoever asked, it would keep its connection for as long
    /// as the lock lasts.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_statement_gives_up_on_a_lock_and_leaves_its_connection_to_the_next(pool: PgPool) {
        sqlx::raw_sql("CREATE TABLE things (id int)")
            .execute(&pool)
            .await
            .expect("a table");
        let mut holder = pool.begin().await.expect("a transaction");
        sqlx::raw_sql("LOCK TABLE things")
            .execute(&mut *holder)
            .await
            .expect("the lock");
        let serve = as_serve(&pool, "");
        // Its connection is open: the time below is the statement's.
        assert_eq!(lock_timeout(&serve).await, "2s");

        let began = Instant::now();
        let read = sqlx::query("SELECT * FROM things").fetch_all(&serve).await;
        let waited = began.elapsed();

        let error = read.expect_err("the table is locked");
        let code = error.as_database_error().and_then(|error| error.code());
        assert_eq!(code.as_deref(), Some("55P03"), "{error}");
        assert!(
            (LOCK_WAIT..LOCK_WAIT * 2).contains(&waited),
            "it waited {waited:?}"
        );
        // One that waits for no lock takes as long as it needs.
        let slow = sqlx::query("SELECT pg_sleep(2.5)").execute(&serve).await;
        slow.expect("the connection serves the next");
        holder.rollback().await.expect("the lock goes");
        let read = sqlx::query("SELECT * FROM things").fetch_all(&serve).await;
        assert!(read.is_ok_and(|rows| rows.is_empty()));
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_migration_waits_for_as_long_as_it_says_itself(pool: PgPool) {
        listen_to_migrate();
        sqlx::raw_sql("CREATE TABLE things (id int)")
            .execute(&pool)
            .await
            .expect("a table");
        // Another process migrates, and somebody reads the table, for longer
        // than a statement of `serve` may wait.
        let mut migrating = pool.acquire().await.expect("a connection");
        hold_migration_lock(&mut migrating).await;
        let mut reading = pool.begin().await.expect("a transaction");
        sqlx::raw_sql("LOCK TABLE things IN ACCESS SHARE MODE")
            .execute(&mut *reading)
            .await
            .expect("the lock");
        let others = async {
            tokio::time::sleep(LOCK_WAIT + Duration::from_millis(500)).await;
            let unlock = sqlx::query("SELECT pg_advisory_unlock_all()");
            unlock.execute(&mut *migrating).await.expect("it ends");
            tokio::time::sleep(LOCK_WAIT + Duration::from_millis(500)).await;
            reading.rollback().await.expect("it ends");
        };

        let serve = as_serve(&pool, "");
        let migrators = [&migrator("ALTER TABLE things ADD COLUMN name text")];
        let (migrated, ()) = tokio::join!(migrate(&serve, &migrators), others);

        migrated.expect("it waits for both");
        // The connections that serve requests limit their waits all the same.
        assert_eq!(lock_timeout(&serve).await, "2s");
    }

    /// All that the history holds, a line for each migration.
    async fn recorded(connection: &mut PgConnection) -> Vec<String> {
        sqlx::query_scalar("SELECT to_jsonb(m)::text FROM _sqlx_migrations m ORDER BY version")
            .fetch_all(connection)
            .await
            .expect("the history is read")
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_history_says_where_each_migration_stands_and_is_left_as_it_was(pool: PgPool) {
        listen_to_migrate();
        let ran = Migrator::with_migrations(vec![
            migration(1, "stays as it was", Simple, "CREATE TABLE one (x int)"),
            migration(2, "is edited", Simple, "CREATE TABLE two (x int)"),
            migration(
                3,
                "is in a later build",
                Simple,
                "CREATE TABLE three (x int)",
            ),
            migration(4, "fails", Simple, "CREATE TABLE four (x int)"),
        ]);
        migrate(&pool, &[&ran]).await.unwrap();
        let mut other = pool.acquire().await.unwrap();
        // As sqlx never does itself.
        sqlx::raw_sql("UPDATE _sqlx_migrations SET success = false WHERE version = 4")
            .execute(&mut *other)
            .await
            .unwrap();
        let before = recorded(&mut other).await;
        let build = Migrator::with_migrations(vec![
            migration(1, "stays as it was", Simple, "CREATE TABLE one (x int)"),
            migration(2, "is edited", Simple, "CREATE TABLE two (x bigint)"),
            migration(4, "fails", Simple, "CREATE TABLE four (x int)"),
            migration(5, "is new", ReversibleUp, "CREATE TABLE five (x int)"),
            migration(5, "is new", ReversibleDown, "DROP TABLE five"),
        ]);

        // Another process holds the locks that `migrate` takes.
        hold_migration_lock(&mut other).await;
        other.lock().await.unwrap();
        let found = tokio::time::timeout(
            Duration::from_secs(20),
            migration_status(&pool, &build, "_sqlx_migrations"),
        )
        .await
        .expect("it waits for no lock")
        .unwrap();

        let found: Vec<_> = found
            .iter()
            .map(|migration| {
                let description = migration.description.as_deref().unwrap_or_default();
                format!("{} {description}: {}", migration.version, migration.state)
            })
            .collect();
        assert_eq!(
            found,
            [
                "1 stays as it was: applied",
                "2 is edited: changed",
                "3 : not in this build",
                "4 fails: failed",
                "5 is new: pending",
            ]
        );
        assert_eq!(recorded(&mut other).await, before);
        assert_eq!(table(&mut other, "five").await, None, "it migrated");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn without_a_history_every_migration_is_pending_and_nothing_is_made(pool: PgPool) {
        let mut connection = pool.acquire().await.unwrap();
        let build = migrator("CREATE TABLE migrated (x int)");
        let pending = [MigrationStatus {
            version: 1,
            description: Some("the only one".to_owned()),
            state: MigrationState::Pending,
        }];
        let read = async || migration_status(&pool, &build, "billing._sqlx_migrations").await;

        // Neither the module's schema nor its history exists, then the
        // schema alone.
        assert_eq!(read().await.unwrap(), pending);
        let schema: Option<String> = sqlx::query_scalar("SELECT to_regnamespace('billing')::text")
            .fetch_one(&mut *connection)
            .await
            .unwrap();
        assert_eq!(schema, None, "it made the schema");
        sqlx::raw_sql("CREATE SCHEMA billing")
            .execute(&mut *connection)
            .await
            .unwrap();
        assert_eq!(read().await.unwrap(), pending);

        let history = table(&mut connection, "billing._sqlx_migrations").await;
        assert_eq!(history, None, "it made the history");
        assert_eq!(table(&mut connection, "migrated").await, None);
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_module_has_migrated_once_a_migration_of_it_has_succeeded(pool: PgPool) {
        listen_to_migrate();
        // A login that may use nothing of the test's.
        let options = (*pool.connect_options()).clone();
        let nobody = options.options([("role", "pg_signal_backend")]);
        let nobody = PgPoolOptions::new().connect_lazy_with(nobody);
        let billing = async || {
            let [owner, nobody] = [&pool, &nobody].map(|pool| has_migrated(pool, "billing"));
            (owner.await.unwrap(), nobody.await.unwrap())
        };
        // As a module's: in its own schema, its history too.
        let module = |name: &'static str, sql: &'static str| {
            let mut module = migrator(sql);
            module.create_schema(name);
            module.dangerous_set_table_name(format!("{name}._sqlx_migrations"));
            module
        };

        // Others', one with the schema's name inside its own.
        let orders = module("orders", "CREATE TABLE orders.orders ()");
        let old = module("billing_old", "CREATE TABLE billing_old.invoices ()");
        migrate(&pool, &[&orders, &old]).await.unwrap();
        assert_eq!(billing().await, (false, false));
        // A schema of that name that is not the module's.
        sqlx::raw_sql("CREATE SCHEMA billing; CREATE TABLE billing.invoices ()")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(billing().await, (false, false), "its history is not there");
        sqlx::raw_sql("DROP SCHEMA billing CASCADE")
            .execute(&pool)
            .await
            .unwrap();
        let fails = module("billing", "CREATE TABLE billing.invoices (); SELECT 1 / 0");
        assert!(migrate(&pool, &[&fails]).await.is_err());
        let history = "SELECT count(*) FROM billing._sqlx_migrations";
        let applied: i64 = sqlx::query_scalar(history).fetch_one(&pool).await.unwrap();
        assert_eq!(applied, 0, "the history is there, and holds nothing");
        assert_eq!(billing().await, (false, false), "nothing has succeeded");

        // It leaves no table: a module may keep its data elsewhere.
        let mended = module("billing", "SELECT 1");
        migrate(&pool, &[&mended]).await.unwrap();

        assert_eq!(billing().await, (true, true));
        let read = sqlx::raw_sql("SELECT FROM billing._sqlx_migrations")
            .execute(&nobody)
            .await;
        assert!(read.is_err(), "the login may read the module's schema");
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn migrate_fails_on_just_the_states_that_are_said_to_stop_it(pool: PgPool) {
        listen_to_migrate();
        // It can run again, where the history has lost it.
        let build = migrator("CREATE TABLE IF NOT EXISTS migrated (x int)");
        // What becomes of a history that holds the migration, and where the
        // last migration then stands.
        let cases = [
            ("SELECT 1", MigrationState::Applied),
            ("TRUNCATE _sqlx_migrations", MigrationState::Pending),
            (
                "UPDATE _sqlx_migrations SET checksum = 'another'",
                MigrationState::Changed,
            ),
            (
                "INSERT INTO _sqlx_migrations SELECT 2, description, installed_on, success, \
                 checksum, execution_time FROM _sqlx_migrations",
                MigrationState::NotInThisBuild,
            ),
            (
                "UPDATE _sqlx_migrations SET success = false",
                MigrationState::Failed,
            ),
        ];
        for (becomes, state) in cases {
            sqlx::raw_sql("DROP TABLE IF EXISTS _sqlx_migrations")
                .execute(&pool)
                .await
                .unwrap();
            migrate(&pool, &[&build]).await.unwrap();
            sqlx::raw_sql(becomes).execute(&pool).await.unwrap();

            let found = migration_status(&pool, &build, "_sqlx_migrations")
                .await
                .unwrap();
            let last = found.last().expect("the migration is listed").state;
            assert_eq!(last, state, "{becomes}");
            let migrated = migrate(&pool, &[&build]).await;
            assert_eq!(
                migrated.is_err(),
                state.stops_migrate(),
                "{becomes}: {migrated:?}"
            );
        }
    }

    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn a_wait_that_is_given_up_is_a_busy_database_and_what_it_refuses_is_not(pool: PgPool) {
        let table = sqlx::raw_sql("CREATE TABLE held (id int)");
        table.execute(&pool).await.unwrap();
        let mut lock = pool.begin().await.unwrap();
        let locked = sqlx::raw_sql("LOCK TABLE held").execute(&mut *lock).await;
        locked.unwrap();
        let mut other = pool.acquire().await.unwrap();

        // What a failed one sets is undone with it.
        for (statement, busy) in [
            ("SET lock_timeout = '50ms'; SELECT id FROM held", true),
            ("SET statement_timeout = '50ms'; SELECT id FROM held", true),
            ("SELECT 1; LOCK TABLE held NOWAIT", true),
            ("SELECT id FROM gone", false),
            ("SELECT 1 / 0", false),
            // As a server does that stops. It is the last on its connection.
            ("SELECT pg_terminate_backend(pg_backend_pid())", false),
        ] {
            let refused = sqlx::raw_sql(statement).execute(&mut *other).await;
            let refused = refused.expect_err(statement);
            assert_eq!(is_busy(&refused), busy, "{statement}: {refused}");
        }

        let full = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_secs(2))
            .connect_lazy_with((*pool.connect_options()).clone());
        let _held = full.acquire().await.unwrap();
        let no_connection = full.acquire().await.expect_err("it has one alone");
        assert!(is_busy(&no_connection), "{no_connection}");
    }
}
