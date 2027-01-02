//! How many queries each list of this program's modules makes, and that none
//! makes more when it has more rows.
//!
//! [`LISTS`] has a row for each list, over REST and GraphQL, which says what
//! makes a row of it. The test asks for each on Postgres when it has 2 rows,
//! and again when it has 20: a list that asks the database once for each row
//! answers right, and only the number of its queries shows it. How many each
//! list makes is in `server/queries.txt`, so that a review sees it change. A
//! list that is left out fails.
//!
//! `cargo xtask new-module` writes the row and the lines of the list that it
//! makes. Those of Bento's own modules are in Bento's tests.

// Whatever a row may say, whether this program's rows say it yet or not.
use testing::queries::*;

/// Every list: the REST route, the GraphQL field that answers the same
/// (`rest_only` and `graphql_only` where there is one alone), and the
/// requests that make one row of it, each with its body, in JSON.
///
/// An admin sends them, and asks for the list. `<n>` stands for a number that
/// no other row has, and `<made>` for the id of what the request before it
/// made. What the rows need first, such as a feature turned on, goes in
/// `.after(…)`, and a row that no request makes in `.rows_made_by(…)`.
const LISTS: &[List] = &[
    // Each module's lists, under its name.
    // example:start
    // orders
    list("GET /api/v1/orders", "orders")
        .rows(&[("POST /api/v1/orders", Some(r#"{ "totalCents": 1250 }"#))]),
    // example:end
];

#[tokio::test]
async fn every_list_has_a_row() {
    check_lists(&server::program(), LISTS).await;
}

/// What needs Postgres, whose tests CI runs apart.
mod postgres {
    use super::*;

    /// 2 rows and 20 take the same, as many as `server/queries.txt` says.
    /// Where the change is meant, `UPDATE_SNAPSHOTS=1` writes the file anew.
    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn no_list_makes_more_queries_for_more_rows() {
        check_queries(&server::program(), LISTS, env!("CARGO_MANIFEST_DIR"));
    }
}
