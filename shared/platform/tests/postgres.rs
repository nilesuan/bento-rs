//! What only Postgres can show about `PgTimestamp` (ADR 0058): a time reads
//! back as it was bound, and a stored time reads as chrono read it, in the
//! binary form of a prepared query and in the text form of the simple query
//! protocol, in any session time zone. Ignored by default, like the
//! contracts' Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use kernel::Timestamp;
use platform::database::PgTimestamp;
use sqlx::{PgConnection, PgPool, Row as _};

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
}
