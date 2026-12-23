//! Helpers for tests of Postgres adapters, and of what stands in front of
//! Postgres (feature `testing`).

// Helpers for tests: a panic here fails the test that called it, as it
// should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

pub mod pooler;

use kernel::{Action, Actor, Change, ChangeFilter, Clock, PageRequest, SystemClock};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, postgres::PgPoolOptions};

use crate::database::{Database, list_changes, record_change};

/// `pool`'s database, with a reader that may not write: its sessions are
/// read-only. A contract test that builds its Postgres adapter with it
/// shows that the adapter writes nothing through the reader, and that what
/// it reads from the reader is only read.
pub fn with_read_only_reader(pool: PgPool) -> Database {
    let options = (*pool.connect_options())
        .clone()
        .options([("default_transaction_read_only", "on")]);
    let reader = PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(options);
    Database::new(pool, reader)
}

/// Checks that `table`, a module's table of changes such as
/// `access.changes`, refuses to have its records edited or removed
/// (ADR 0046). It saves a record, then tries to update, delete and
/// truncate, with and without a row to match, and finds the record as it
/// was. When the test's login may set `session_replication_role`, as a
/// superuser may, it tries again in `replica` mode, which skips every
/// trigger not enabled `ALWAYS`. Each module that records changes runs it
/// in its Postgres tests.
pub async fn changes_refuse_edits(pool: &PgPool, table: &'static str) {
    let change = Change::new(
        &Actor::system(),
        Action::new("testing:Check"),
        "urn:bento::testing:thing/kept",
        SystemClock.now(),
    );
    let mut conn = pool
        .acquire()
        .await
        .expect("a connection to the test database");
    record_change(&mut conn, table, &change)
        .await
        .expect("a record is saved");

    let edits = [
        format!("UPDATE {table} SET action = 'testing:Edited'"),
        format!("UPDATE {table} SET action = 'testing:Edited' WHERE false"),
        format!("DELETE FROM {table}"),
        format!("DELETE FROM {table} WHERE false"),
        format!("TRUNCATE {table}"),
    ];
    for edit in &edits {
        assert_refused(&mut conn, edit).await;
    }
    match sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await
    {
        Ok(_) => {
            for edit in &edits {
                assert_refused(&mut conn, edit).await;
            }
            sqlx::query("RESET session_replication_role")
                .execute(&mut *conn)
                .await
                .expect("the setting is reset");
        }
        // insufficient_privilege: a login that may not set it cannot skip
        // triggers that way.
        Err(error) if sqlstate(&error).as_deref() == Some("42501") => {}
        Err(error) => panic!("could not set session_replication_role: {error}"),
    }

    let kept = list_changes(
        pool,
        table,
        &ChangeFilter::default(),
        &PageRequest::first(10).expect("a page of 10"),
    )
    .await
    .expect("the records are read");
    assert_eq!(kept.into_items(), vec![change]);
}

/// Runs `edit` and checks that the trigger of ADR 0046 refused it.
async fn assert_refused(conn: &mut PgConnection, edit: &str) {
    let Err(error) = sqlx::query(AssertSqlSafe(edit.to_owned()))
        .execute(&mut *conn)
        .await
    else {
        panic!("`{edit}` was not refused");
    };
    let refused = error
        .as_database_error()
        .is_some_and(|error| error.message().contains("is append-only"));
    assert!(refused, "`{edit}` failed, but not as refused: {error}");
}

/// The SQLSTATE code of a database error.
fn sqlstate(error: &sqlx::Error) -> Option<String> {
    error
        .as_database_error()
        .and_then(|error| error.code())
        .map(|code| code.into_owned())
}
