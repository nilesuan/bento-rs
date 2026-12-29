//! Helpers for tests of Postgres adapters, and of what stands in front of
//! Postgres (feature `testing`).

// Helpers for tests: a panic here fails the test that called it, as it
// should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

pub mod pooler;

use std::collections::BTreeSet;

use kernel::{Action, Actor, Author, Change, ChangeFilter, Clock, PageRequest, SystemClock};
use sqlx::{AssertSqlSafe, PgConnection, PgPool, postgres::PgPoolOptions};
use uuid::Uuid;

use crate::{
    config::EncryptionMode,
    crypto::{EncryptedColumn, Encryption, ModuleKeys, Protected, SignedList, SignedTable, Tie},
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
/// adapter that encrypts or signs what is on the lists of `protected`. Every
/// key of one test process has the same root key.
pub async fn module_keys(
    pool: &PgPool,
    module: &'static str,
    protected: impl Into<Protected>,
    mode: EncryptionMode,
) -> ModuleKeys {
    let encryption = Encryption::for_tests().with_mode(mode);
    ModuleKeys::start(module, pool.clone().into(), protected, &encryption)
        .await
        .expect("the module's key")
}

/// As [`module_keys`], for a test whose database does not answer: they have
/// read nothing.
pub fn unread_module_keys(
    pool: &PgPool,
    module: &'static str,
    protected: impl Into<Protected>,
) -> ModuleKeys {
    ModuleKeys::unread(
        module,
        pool.clone().into(),
        protected,
        &Encryption::for_tests(),
    )
}

/// Checks that `module`'s migrations made what its list of encrypted
/// columns needs (ADR 0180): the table of its keys, `<module>.data_keys`,
/// that of its changes, `<module>.changes`, which records each version of its
/// key (ADR 0181), and in each table on the list an id, a `key_version` with
/// an index, the columns themselves, and what they are tied to. Where one
/// takes the place of a readable column, an index finds the rows in which
/// that one holds a text. What a value is tied to is of a type whose bytes the
/// code can give as Postgres sends them, and no name needs quotes. Each module
/// that encrypts a column runs it in its Postgres tests.
pub async fn encrypted_columns_are_there(
    pool: &PgPool,
    module: &'static str,
    columns: &'static [EncryptedColumn],
) {
    for EncryptedColumn {
        table,
        id,
        name,
        replaces,
        mark,
        ties,
    } in columns
    {
        let mut names = vec![*table, *id, *name];
        names.extend(*replaces);
        names.extend(mark.map(|mark| mark.column));
        names.extend(*ties);
        assert_plain(pool, &names).await;
        assert_type(pool, table, id, &["uuid not null"]).await;
        assert_type(pool, table, "key_version", &["integer", "integer not null"]).await;
        assert_index(pool, table, "key_version", None).await;
        assert_type(pool, table, name, &["bytea", "bytea not null"]).await;
        if let Some(readable) = replaces {
            assert_type(pool, table, readable, &["text not null"]).await;
            let holds_a_text = format!("({readable} <> ''::text)");
            assert_index(pool, table, id, Some(&holds_a_text)).await;
        }
        for tie in *ties {
            let found = type_of(pool, table, tie).await;
            let found = found.strip_suffix(" not null").unwrap_or(&found);
            assert!(
                TIED_TYPES.contains(&found),
                "{table}.{tie} is {found}, whose bytes the code would have to give as Postgres \
                 sends them: a value that is tied to it would be lost once the module's key is \
                 changed. Tie it to one of {}",
                TIED_TYPES.join(", ")
            );
        }
        if let Some(mark) = mark {
            type_of(pool, table, mark.column).await;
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
    assert_recorded(&keys).await;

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

/// The types of a column that a value is tied to: the code gives what it
/// holds in the bytes that Postgres sends (`Tie`), which for these are a
/// text's own, or the 16 of a UUID. Whatever reads the value gives the same
/// again, right or wrong, so only a change of the key would find a mistake.
const TIED_TYPES: [&str; 3] = ["uuid", "text", "character varying"];

/// The types of a signed column. A signature is made of the bytes that the
/// code binds, and checked against those that Postgres sends, and of these
/// types it sends what it was given. Others it stores in a form of its own:
/// it cuts a time to the digits of a `TIMESTAMPTZ(3)`, fills a `CHAR(5)` with
/// blanks, takes those off that do not fit into a `VARCHAR(5)`, and writes a
/// `JSONB`, a `NUMERIC` or an empty array anew.
pub(crate) const SIGNED_TYPES: [&str; 12] = [
    "uuid",
    "text",
    "character varying",
    "boolean",
    "smallint",
    "integer",
    "bigint",
    "double precision",
    "bytea",
    "json",
    "date",
    "timestamp with time zone",
];

/// Checks that `module`'s migrations made what its list of signed tables
/// needs (ADR 0182): in each an `id`, a `key_version` with an index, a
/// `signature`, and the columns that this covers, each of a type whose values
/// come back as they were signed; the link tables of its lists, with an index
/// on whose list it is; and the tables of its keys and of its changes. No name
/// needs quotes, and no foreign key changes behind the code's back what a
/// signature covers. Each module that signs a table runs it in its Postgres
/// tests, with [`every_column_has_its_place`].
pub async fn signed_tables_are_there(
    pool: &PgPool,
    module: &'static str,
    tables: &'static [SignedTable],
) {
    for SignedTable {
        name,
        columns,
        lists,
    } in tables
    {
        assert_plain(pool, &[*name]).await;
        assert_plain(pool, columns).await;
        assert_type(pool, name, "id", &["uuid not null"]).await;
        assert_type(pool, name, "key_version", &["integer"]).await;
        assert_index(pool, name, "key_version", None).await;
        assert_type(pool, name, "signature", &["bytea"]).await;
        for column in *columns {
            let found = type_of(pool, name, column).await;
            let found = found.strip_suffix(" not null").unwrap_or(&found);
            assert!(
                SIGNED_TYPES.contains(&found),
                "{name}.{column} is {found}, which may not come back as it was signed. Take one \
                 of {}, and check in the domain what the type would",
                SIGNED_TYPES.join(", ")
            );
        }
        let mut covered = vec!["id", "key_version", "signature"];
        covered.extend(*columns);
        assert_no_key_edits(pool, name, &covered, None).await;
        for list in *lists {
            let SignedList {
                table, owner, item, ..
            } = list;
            assert_plain(pool, &[*table, *owner, *item]).await;
            for id in [owner, item] {
                assert_type(pool, table, id, &["uuid not null"]).await;
            }
            // Each check of a row reads what is on its lists.
            assert_index(pool, table, owner, None).await;
            assert_no_key_edits(pool, table, &[owner, item], Some(list)).await;
        }
    }
    let keys = module_keys(pool, module, tables, EncryptionMode::On).await;
    keys.to_write().await.expect("the key");
    assert_recorded(&keys).await;
}

/// Checks that the module's table of changes says who made its key.
async fn assert_recorded(keys: &ModuleKeys) {
    let module = keys.module();
    let filter = ChangeFilter {
        resource: Some(kernel::urn(module, "key", 1)),
        ..ChangeFilter::default()
    };
    let page = PageRequest::first(10).expect("a page of 10");
    let changes = keys.list_changes(&filter, &page).await;
    let changes = changes.expect("the module's changes").into_items();
    let made: Vec<_> = changes
        .iter()
        .map(|change| (change.by, change.action.as_str()))
        .collect();
    assert_eq!(
        made,
        [(Author::System, format!("{module}:MakeKey").as_str())],
        "{module}.changes records the first version of the module's key"
    );
}

/// Checks that each column in the schema `schema` is signed or encrypted, by
/// the lists of `protected`, or is one of `readable`, which gives a reason
/// for each: `("sessions.used_at", "…")`. So nobody adds a column that has a
/// say in who someone is, or what they may do, and forgets that whoever can
/// change the database could then change it. The tables of keys, of changes
/// and of migrations are no part of it.
pub async fn every_column_has_its_place(
    pool: &PgPool,
    schema: &'static str,
    protected: impl Into<Protected>,
    readable: &[(&str, &str)],
) {
    let Protected { encrypted, signed } = protected.into();
    let mut places = BTreeSet::new();
    for column in encrypted {
        for name in [
            Some(column.name),
            column.replaces,
            Some(column.id),
            Some("key_version"),
        ] {
            places.extend(name.map(|name| format!("{}.{name}", column.table)));
        }
    }
    for table in signed {
        for name in ["id", "key_version", "signature"]
            .iter()
            .chain(table.columns)
        {
            places.insert(format!("{}.{name}", table.name));
        }
        for list in table.lists {
            for name in [list.owner, list.item] {
                places.insert(format!("{}.{name}", list.table));
            }
        }
    }
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT table_name || '.' || column_name FROM information_schema.columns \
         WHERE table_schema = $1 \
           AND table_name NOT IN ('data_keys', 'changes', '_sqlx_migrations') \
         ORDER BY table_name, ordinal_position",
    )
    .bind(schema)
    .fetch_all(pool)
    .await
    .expect("the schema's columns");
    for column in &columns {
        let reason = readable.iter().find(|(name, _)| name == column);
        let placed = places.contains(&format!("{schema}.{column}"));
        assert!(
            placed || reason.is_some_and(|(_, why)| !why.is_empty()),
            "{schema}.{column} is neither signed nor encrypted: whoever can change the database \
             can change it. Sign it, or say here why nobody gains anything from that"
        );
        assert!(
            !(placed && reason.is_some()),
            "{schema}.{column} is signed or encrypted, and needs no reason"
        );
    }
    for (column, _) in readable {
        let there = columns.iter().any(|name| name == column);
        assert!(there, "{schema} has no {column}, which has a reason here");
    }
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

/// Checks that Postgres takes each of `names` as it stands. The queries of
/// [`ModuleKeys`] write them without quotes, and there `user`, say, is no
/// column, but the login that asks.
async fn assert_plain(pool: &PgPool, names: &[&str]) {
    for name in names {
        for part in name.split('.') {
            let is_plain: bool = sqlx::query_scalar("SELECT quote_ident($1) = $1")
                .bind(part)
                .fetch_one(pool)
                .await
                .expect("how Postgres writes the name");
            assert!(
                is_plain,
                "{name}: without quotes, which `platform::crypto` leaves out, Postgres takes \
                 `{part}` for something else. Choose another name"
            );
        }
    }
}

/// Checks that no foreign key of `table` has Postgres change what a signature
/// covers, as the row that it refers to is deleted or gets another key: it
/// signs nothing, and whose row it is would count no more. `covered` are the
/// columns that a signature covers, and `list` is what the table is, where it
/// is the link table of one.
async fn assert_no_key_edits(
    pool: &PgPool,
    table: &str,
    covered: &[&str],
    list: Option<&SignedList>,
) {
    // What it does then is a letter: `c` cascades, `n` sets a null, `d` the
    // default, and the others do nothing.
    let keys: Vec<(String, Vec<String>, String, String)> = sqlx::query_as(
        "SELECT conname::text, \
                ARRAY(SELECT attname::text FROM pg_attribute \
                      WHERE attrelid = conrelid AND attnum = ANY(conkey)), \
                confdeltype::text, confupdtype::text \
         FROM pg_constraint WHERE contype = 'f' AND conrelid = $1::regclass ORDER BY conname",
    )
    .bind(table)
    .fetch_all(pool)
    .await
    .expect("the table's foreign keys");
    for (key, columns, on_delete, on_update) in keys {
        let is_covered = columns.iter().any(|name| covered.contains(&name.as_str()));
        let writes = matches!(on_delete.as_str(), "n" | "d")
            || matches!(on_update.as_str(), "c" | "n" | "d");
        assert!(
            !(is_covered && writes),
            "{table}: the foreign key {key} has Postgres change a column that a signature covers, \
             and sign nothing, so that the row counts no more. Leave out its `ON DELETE SET …` \
             and `ON UPDATE …`, and change the column in the code, which signs the row"
        );
        let Some(list) = list else {
            continue;
        };
        let takes_off = on_delete == "c" && columns != [list.owner];
        let is_promised =
            list.items_taken_off_first && columns.iter().any(|name| name == list.item);
        assert!(
            !takes_off || is_promised,
            "{table}: the foreign key {key} has Postgres take what is deleted off a list, and \
             sign nothing, so that whose list it is counts no more. Leave out its `ON DELETE \
             CASCADE`, and take it off in the code first: the text of `SignedList` has the \
             steps. Where a merged migration made the key, say that the code does so with \
             `SignedList::items_taken_off_first`"
        );
    }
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
