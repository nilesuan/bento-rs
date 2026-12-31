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
        rollout::roll_out,
    };

    /// What a migration may not do while the last release runs, since that
    /// one would fail, or lose something: each with the request that shows
    /// it. The check of migrations refuses some of these by their words
    /// (`cargo xtask migrations`). Here they run.
    const BREAKS: [(&str, &str, &str); 4] = [
        (
            "takes away a column that the last release reads",
            "ALTER TABLE orders.orders DROP COLUMN total_cents",
            "GET /api/v1/orders",
        ),
        (
            "adds a column that has to be filled, which the last release does not know",
            "ALTER TABLE orders.orders ADD COLUMN region TEXT NOT NULL DEFAULT 'here'; \
             ALTER TABLE orders.orders ALTER COLUMN region DROP DEFAULT",
            "POST /api/v1/orders",
        ),
        (
            "writes a value that the last release cannot read",
            "ALTER TABLE orders.orders DROP CONSTRAINT orders_status_check; \
             UPDATE orders.orders SET status = 'returned'",
            "GET /api/v1/orders",
        ),
        (
            "loses some of what people have",
            "DELETE FROM orders.orders WHERE id IN \
                 (SELECT id FROM orders.orders ORDER BY placed_at LIMIT 10)",
            "GET /api/v1/orders",
        ),
    ];

    #[test]
    #[ignore = "starts the last release, which needs DATABASE_URL and Valkey; run with --include-ignored"]
    fn an_upgrade_and_the_way_back_fail_no_request_and_lose_nothing() {
        let Some(last) = last_release() else { return };

        let done = roll_out("whole", last, &this_version(), None);

        match done {
            Ok(summary) => println!("{summary}"),
            Err(failed) => panic!("{failed}"),
        }
    }

    /// Or the test above could pass whatever a migration does.
    #[test]
    #[ignore = "starts the last release, which needs DATABASE_URL and Valkey; run with --include-ignored"]
    fn a_migration_that_breaks_the_last_release_is_noticed() {
        let Some(last) = last_release() else { return };

        for (at, (what, sql, request)) in BREAKS.iter().enumerate() {
            let done = roll_out(&format!("break_{at}"), last, &this_version(), Some(sql));

            let failed = done.expect_err(what);
            let step = format!("{} alone, on the tables of this version", last.name);
            assert!(failed.contains(&step), "{what}: {failed}");
            let which = format!("{request}, answered by {}", last.name);
            assert!(failed.contains(&which), "{what}: {failed}");
        }
    }
}
