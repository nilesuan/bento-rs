//! What only Postgres can show about `PgTimestamp` (ADR 0058): a time reads
//! back as it was bound, and a stored time reads as chrono read it, in the
//! binary form of a prepared query and in the text form of the simple query
//! protocol. Ignored by default, like the contracts' Postgres runs.

use kernel::Timestamp;
use platform::database::PgTimestamp;
use sqlx::{PgPool, Row as _};

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use super::*;

    fn at(seconds: i64, nanos: u32) -> Timestamp {
        Timestamp::from_timestamp(seconds, nanos).expect("a time")
    }

    /// What `sql`, a query of one `timestamptz`, reads as: in binary, then
    /// in text. `None` where the value is refused.
    async fn read(pool: &PgPool, sql: &'static str) -> [Option<Timestamp>; 2] {
        let binary = sqlx::query_scalar::<_, PgTimestamp>(sql)
            .fetch_one(pool)
            .await;
        let text = sqlx::raw_sql(sql)
            .fetch_one(pool)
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
        let now = at(1_796_809_691, 123_456_000);
        assert_eq!(
            read(&pool, "SELECT '2026-12-09 09:48:11.123456+00'::timestamptz").await,
            [Some(now); 2]
        );
        // In text, Postgres writes a year before 1 with `BC`, and one past
        // 9999 with five digits or more, neither of which chrono read.
        assert_eq!(
            read(
                &pool,
                "SELECT '0001-12-31 23:59:59.999999+00 BC'::timestamptz"
            )
            .await,
            [Some(at(-62_135_596_801, 999_999_000)), None]
        );
        // Past the year 9999, but in those chrono could hold, up to its
        // latest instant: the latest one.
        assert_eq!(
            read(&pool, "SELECT '10000-01-01 00:00:00+00'::timestamptz").await,
            [Some(Timestamp::MAX), None]
        );
        assert_eq!(
            read(
                &pool,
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
            assert_eq!(read(&pool, sql).await, [None, None], "{sql}");
        }
    }
}
