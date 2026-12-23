//! What only Postgres can show. About `PgTimestamp` (ADR 0058): a time reads
//! back as it was bound, Postgres takes a bound time where `holds` says it
//! holds it, and a stored time reads as chrono read it, in the
//! binary form of a prepared query and in the text form of the simple query
//! protocol, in any session time zone. About `migrate`: a process that waits
//! for its turn to migrate lets the process that migrates build an index
//! concurrently, and one whose migration fails leaves no lock held. Ignored
//! by default, like the contracts' Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{
    fmt,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use kernel::Timestamp;
use platform::database::{MIGRATION_LOCK, PgTimestamp, migrate};
use sqlx::{
    PgConnection, PgPool, Row as _, SqlSafeStr as _,
    migrate::{Migrate as _, MigrateError, Migration, MigrationType, Migrator},
    postgres::PgPoolOptions,
};
use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::layer::SubscriberExt as _;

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
        Migrator::with_migrations(vec![Migration::new(
            1,
            "the only one".into(),
            MigrationType::Simple,
            sql.into_sql_str(),
            false,
        )])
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

    /// What `platform::database` logs at `INFO`, in a future that has it
    /// as its subscriber.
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
        // A pool that keeps an idle connection for minutes, as the server's
        // do. The test's own closes one within a second, which would free
        // its locks all the same.
        let server = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with((*pool.connect_options()).clone());
        let failed = migrate(&server, &[&migrator("SELECT 1 / 0")]).await;
        assert!(
            matches!(failed, Err(MigrateError::ExecuteMigration(_, 1))),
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
}
