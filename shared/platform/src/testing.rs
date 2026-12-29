//! Helpers for tests of Postgres adapters, and of what stands in front of
//! Postgres (feature `testing`).

// Helpers for tests: a panic here fails the test that called it, as it
// should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

pub mod pooler;

use kernel::{Action, Actor, Change, ChangeFilter, Clock, PageRequest, SystemClock};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

use crate::{
    config::EncryptionMode,
    crypto::{EncryptedColumn, Encryption, ModuleKeys, Tie},
    database::{Database, list_changes, record_change},
};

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

/// The key of `module` in `pool`'s database, made if it has none, as an
/// instance whose `APP_ENCRYPTION` is `mode` uses it: for the tests of an
/// adapter that encrypts `columns`. Every key of one test process has the
/// same root key.
pub async fn module_keys(
    pool: &PgPool,
    module: &'static str,
    columns: &'static [EncryptedColumn],
    mode: EncryptionMode,
) -> ModuleKeys {
    let encryption = Encryption::for_tests().with_mode(mode);
    ModuleKeys::start(module, pool.clone().into(), columns, &encryption)
        .await
        .expect("the module's key")
}

/// As [`module_keys`], for a test whose database does not answer: they have
/// read nothing.
pub fn unread_module_keys(
    pool: &PgPool,
    module: &'static str,
    columns: &'static [EncryptedColumn],
) -> ModuleKeys {
    ModuleKeys::unread(
        module,
        pool.clone().into(),
        columns,
        &Encryption::for_tests(),
    )
}

/// Checks that `module`'s migrations made what its list of encrypted
/// columns needs (ADR 0180): the table of its keys, `<module>.data_keys`,
/// and in each table on the list an `id`, a `key_version` with an index, the
/// columns themselves, and what they are tied to. Where one takes the place
/// of a readable column, an index finds the rows in which that one holds a
/// text. Each module that encrypts a column runs it in its Postgres tests.
pub async fn encrypted_columns_are_there(
    pool: &PgPool,
    module: &'static str,
    columns: &'static [EncryptedColumn],
) {
    for EncryptedColumn {
        table,
        name,
        replaces,
        ties,
    } in columns
    {
        assert_type(pool, table, "id", &["uuid not null"]).await;
        assert_type(pool, table, "key_version", &["integer", "integer not null"]).await;
        assert_index(pool, table, "key_version", None).await;
        assert_type(pool, table, name, &["bytea", "bytea not null"]).await;
        if let Some(readable) = replaces {
            assert_type(pool, table, readable, &["text not null"]).await;
            let holds_a_text = format!("({readable} <> ''::text)");
            assert_index(pool, table, "id", Some(&holds_a_text)).await;
        }
        for tie in *ties {
            type_of(pool, table, tie).await;
        }
    }

    // One instance makes the key, and another reads it.
    let keys = module_keys(pool, module, columns, EncryptionMode::On).await;
    let other = module_keys(pool, module, columns, EncryptionMode::On).await;
    let column = columns.first().expect("a list of columns");
    let ties: Vec<Tie<'_>> = column.ties.iter().map(|tie| (*tie, None)).collect();
    let id = Uuid::now_v7();
    let key = keys.to_write().await.expect("the key");
    let row = key.row(id).tied_to(&ties);
    let sealed = if column.replaces.is_some() {
        let both = row.seal_in_place(column, "a value").expect("sealed");
        both.sealed.expect("it is encrypted")
    } else {
        row.seal(column, b"a value").expect("sealed")
    };
    let opener = other.to_read([1]).await.expect("version 1");
    let opened = opener.row(id, 1).tied_to(&ties).open(column, &sealed);
    assert_eq!(opened, Ok(b"a value".to_vec()));

    for (refused, why) in [
        ("version = 0", "a version is above 0"),
        ("locked_key = NULL", "a version has a key"),
        ("created_at = NULL", "a version says when it was made"),
    ] {
        let edit = format!("UPDATE {module}.data_keys SET {refused}");
        let edited = sqlx::query(AssertSqlSafe(edit)).execute(pool).await;
        assert!(edited.is_err(), "{why}");
    }
    let twice = format!(
        "INSERT INTO {module}.data_keys (id, version, locked_key, created_at) \
         SELECT gen_random_uuid(), version, locked_key, created_at FROM {module}.data_keys"
    );
    let twice = sqlx::query(AssertSqlSafe(twice)).execute(pool).await;
    assert!(twice.is_err(), "each version is there once");
    let noted = format!("UPDATE {module}.data_keys SET unused_since = now(), retired_at = now()");
    sqlx::query(AssertSqlSafe(noted))
        .execute(pool)
        .await
        .expect("a version says when it was retired");
}

/// Whether some row of `table` holds `text` in one of its columns, as text or
/// as bytes, for whoever gets hold of the table: the test of an adapter that
/// encrypts it says no.
pub async fn is_readable_in(pool: &PgPool, table: &'static str, text: &str) -> bool {
    let query = AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1 FROM {table} AS stored, \
                               jsonb_each_text(to_jsonb(stored)) AS field (name, value) \
                        WHERE position($1 IN value) > 0 \
                           OR position(encode(convert_to($1, 'UTF8'), 'hex') IN value) > 0)"
    ));
    sqlx::query_scalar(query)
        .bind(text)
        .fetch_one(pool)
        .await
        .expect("the table's rows")
}

/// The type of `column` in `table`, as `integer not null`.
async fn type_of(pool: &PgPool, table: &str, column: &str) -> String {
    let found: Option<String> = sqlx::query_scalar(
        "SELECT format_type(atttypid, atttypmod) \
                || CASE WHEN attnotnull THEN ' not null' ELSE '' END \
         FROM pg_attribute WHERE attrelid = $1::regclass AND attname = $2",
    )
    .bind(table)
    .bind(column)
    .fetch_optional(pool)
    .await
    .expect("the table's columns");
    found.unwrap_or_else(|| panic!("{table} has no column {column}"))
}

/// Checks that `column` in `table` has one of the types `expected`.
async fn assert_type(pool: &PgPool, table: &str, column: &str, expected: &[&str]) {
    let found = type_of(pool, table, column).await;
    assert!(
        expected.contains(&found.as_str()),
        "{table}.{column} is {found}, not {}",
        expected.join(" or ")
    );
}

/// Checks that an index over the rows of `table` where `condition` holds, or
/// over every row, begins with `column`.
async fn assert_index(pool: &PgPool, table: &str, column: &str, condition: Option<&str>) {
    let found: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_index \
                        JOIN pg_attribute ON attrelid = indrelid AND attnum = indkey[0] \
                        WHERE indrelid = $1::regclass AND attname = $2 AND indisvalid \
                          AND pg_get_expr(indpred, indrelid) IS NOT DISTINCT FROM $3)",
    )
    .bind(table)
    .bind(column)
    .bind(condition)
    .fetch_one(pool)
    .await
    .expect("the table's indexes");
    let of = condition.unwrap_or("every row");
    assert!(found, "{table} has an index on {column} of {of}");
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
