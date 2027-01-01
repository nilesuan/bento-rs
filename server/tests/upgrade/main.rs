//! An upgrade, as a deployment makes one (ADR 0240). The last release runs on
//! a database that people have used. This version migrates that database, and
//! starts beside the last release, which then stops. Later all of it goes
//! back, and forward again ([`rollout`]). Meanwhile people go on asking,
//! whichever of the two answers, and keep account of what they were told
//! ([`people`]), beside what an admin had set up before ([`settings`]). No
//! request may fail, whatever a release confirmed has to be there for the
//! other, and what is to happen once happens once.
//!
//! The last release is built from its tag, which takes some minutes, once
//! ([`releases`]).

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]
#![cfg(unix)]

#[path = "../support/database.rs"]
mod database;
mod deployment;
#[path = "../support/http.rs"]
mod http;
mod mail;
mod people;
mod releases;
mod requests;
mod rollout;
mod settings;

// The tests are in a module named after the integration whose services
// they need, which CI selects them by (xtask/src/integrations.rs).
mod upgrade {
    use super::{
        releases::{last_release, this_version},
        rollout::Rollout,
    };

    /// What a migration may not do while the last release runs: each with how
    /// to undo it, and with a request that the last release then fails, or
    /// answers wrongly. `cargo xtask migrations` refuses some of these by
    /// their words. Here they run.
    const BREAKS: [Break; 4] = [
        Break {
            what: "a column has another name",
            sql: "ALTER TABLE orders.orders RENAME COLUMN total_cents TO cents",
            undo: "ALTER TABLE orders.orders RENAME COLUMN cents TO total_cents",
            request: "GET /api/v1/orders",
        },
        Break {
            what: "a new column has to be filled",
            sql: "ALTER TABLE orders.orders ADD COLUMN region TEXT NOT NULL DEFAULT 'here'; \
                  ALTER TABLE orders.orders ALTER COLUMN region DROP DEFAULT",
            undo: "ALTER TABLE orders.orders DROP COLUMN region",
            request: "POST /api/v1/orders",
        },
        Break {
            what: "a column has values that are new",
            sql: "ALTER TABLE orders.orders DROP CONSTRAINT orders_status_check; \
                  UPDATE orders.orders SET status = 'returned'",
            undo: "UPDATE orders.orders \
                   SET status = CASE WHEN cancelled_at IS NULL THEN 'placed' ELSE 'cancelled' END",
            request: "GET /api/v1/orders",
        },
        Break {
            what: "everybody's first order is gone",
            sql: "DELETE FROM orders.orders WHERE id IN \
                      (SELECT DISTINCT ON (customer_id) id FROM orders.orders \
                       ORDER BY customer_id, placed_at)",
            undo: "",
            request: "GET /api/v1/orders",
        },
    ];

    struct Break {
        what: &'static str,
        sql: &'static str,
        undo: &'static str,
        request: &'static str,
    }

    #[test]
    #[ignore = "starts the last release, which needs DATABASE_URL and Valkey; run with --include-ignored"]
    fn an_upgrade_and_the_way_back_fail_no_request_and_lose_nothing() {
        let Some(last) = last_release() else { return };
        let new = this_version();

        let migrated = Rollout::migrated("whole", last, &new);
        let went = migrated.and_then(|mut rollout| {
            rollout.goes_on("", "")?;
            rollout.there_and_back()
        });

        match went {
            Ok(how) => println!("{how}"),
            Err(failed) => panic!("{failed}"),
        }
    }

    /// Or the test above could pass whatever a migration does.
    #[test]
    #[ignore = "starts the last release, which needs DATABASE_URL and Valkey; run with --include-ignored"]
    fn a_migration_that_breaks_the_last_release_is_noticed() {
        let Some(last) = last_release() else { return };
        let new = this_version();
        let migrated = Rollout::migrated("broken", last, &new);
        let mut rollout = migrated.unwrap_or_else(|failed| panic!("{failed}"));

        for Break {
            what,
            sql,
            undo,
            request,
        } in BREAKS
        {
            let before = rollout.goes_on("", "");
            before.unwrap_or_else(|failed| panic!("before {what}: {failed}"));

            let failed = rollout
                .goes_on(&format!(", where {what}"), sql)
                .expect_err(what);

            let step = format!(
                "{} alone, on the tables of {}, where {what}",
                last.name, new.name
            );
            let request = format!("- {request}, answered by {}: ", last.name);
            assert!(
                failed.starts_with(&step) && failed.contains(&request),
                "{what}: {failed}"
            );
            rollout.sql(undo);
        }
    }
}
