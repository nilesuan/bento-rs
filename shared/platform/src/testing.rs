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
/// code can give as Postgres sends them, no foreign key changes it behind the
/// code's back, and no name needs quotes. Each module that encrypts a column
/// runs it in its Postgres tests.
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
        let mut names = vec![*id, *name, "key_version"];
        names.extend(*replaces);
        names.extend(mark.map(|mark| mark.column));
        names.extend(*ties);
        assert_plain(pool, &[*table]).await;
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
        for key in foreign_keys(pool, table).await {
            assert!(
                !key.changes(&names),
                "{table}: the foreign key {} has Postgres change a column that the value of \
                 {name} is tied to, and encrypt nothing, so that the value opens no more. Leave \
                 out its `ON DELETE SET …` and `ON UPDATE …`, and change the column in the code, \
                 which encrypts the value anew",
                key.name
            );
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
/// signature covers, or leaves a list that no row signs any more. Each module
/// that signs a table runs it in its Postgres tests, with
/// [`every_column_has_its_place`].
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
        let keys = foreign_keys(pool, name).await;
        for key in &keys {
            key.leaves_signatures(name, &covered);
        }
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
            let of_list = foreign_keys(pool, table).await;
            for key in &of_list {
                key.leaves_signatures(table, &[owner, item]);
                key.leaves_list(list, name, &keys);
            }
            // Where a row holds more than its lists, nobody asks for the list
            // of one that is gone.
            if columns.is_empty() {
                for key in &keys {
                    key.takes_list(list, name, &of_list);
                }
            }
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

/// A foreign key of a table, and what Postgres does by itself to the rows
/// that have it, once the row that it refers to is deleted or gets another
/// key. That is a letter: `c` cascades, `n` sets a null, `d` the default, and
/// the others do nothing.
#[derive(sqlx::FromRow)]
struct ForeignKey {
    name: String,
    columns: Vec<String>,
    /// The table that it refers to, with its schema.
    refers_to: String,
    /// The column there for each of its own.
    refers_to_columns: Vec<String>,
    on_delete: String,
    /// Those that `n` and `d` set: all, unless it names some, as from
    /// Postgres 15 on it may.
    set_on_delete: Vec<String>,
    on_update: String,
    /// Whether Postgres does nothing to a row in which one of its columns is
    /// null, as one may be: unless a key is `MATCH FULL`, it does not hold
    /// there.
    skips_nulls: bool,
}

async fn foreign_keys(pool: &PgPool, table: &str) -> Vec<ForeignKey> {
    // Before Postgres 15, `confdelsetcols` is not there: hence the JSON.
    let keys = sqlx::query_as(
        "SELECT conname::text AS name, \
                ARRAY(SELECT attname::text \
                      FROM unnest(conkey) WITH ORDINALITY AS part (number, place) \
                      JOIN pg_attribute ON attrelid = conrelid AND attnum = number \
                      ORDER BY place) AS columns, \
                (SELECT nspname || '.' || relname FROM pg_class \
                 JOIN pg_namespace ON pg_namespace.oid = relnamespace \
                 WHERE pg_class.oid = confrelid) AS refers_to, \
                ARRAY(SELECT attname::text \
                      FROM unnest(confkey) WITH ORDINALITY AS part (number, place) \
                      JOIN pg_attribute ON attrelid = confrelid AND attnum = number \
                      ORDER BY place) AS refers_to_columns, \
                confdeltype::text AS on_delete, \
                ARRAY(SELECT attname::text FROM pg_attribute \
                      WHERE attrelid = conrelid AND attnum = ANY(conkey) \
                        AND coalesce(nullif(to_jsonb(one) -> 'confdelsetcols', 'null'), \
                                     to_jsonb(conkey)) @> to_jsonb(attnum)) AS set_on_delete, \
                confupdtype::text AS on_update, \
                confmatchtype <> 'f' AND EXISTS \
                    (SELECT 1 FROM pg_attribute WHERE attrelid = conrelid \
                     AND attnum = ANY(conkey) AND NOT attnotnull) AS skips_nulls \
         FROM pg_constraint AS one \
         WHERE contype = 'f' AND conrelid = $1::regclass ORDER BY conname",
    );
    let keys = keys.bind(table).fetch_all(pool).await;
    keys.expect("the table's foreign keys")
}

impl ForeignKey {
    fn has(&self, column: &str) -> bool {
        self.columns.iter().any(|name| name == column)
    }

    /// Whether the rows that have it go with the one that it refers to.
    fn cascades(&self) -> bool {
        self.on_delete == "c"
    }

    /// Whether it has Postgres change one of `columns` in a row that stays.
    fn changes(&self, columns: &[&str]) -> bool {
        let changes = |of: &[String]| of.iter().any(|name| columns.contains(&name.as_str()));
        let sets = matches!(self.on_delete.as_str(), "n" | "d");
        let updates = matches!(self.on_update.as_str(), "c" | "n" | "d");
        (sets && changes(&self.set_on_delete)) || (updates && changes(&self.columns))
    }

    /// Checks that it changes none of the columns `covered` of `table`, which
    /// a signature covers: Postgres signs nothing, and whose row it is would
    /// count no more.
    fn leaves_signatures(&self, table: &str, covered: &[&str]) {
        assert!(
            !self.changes(covered),
            "{table}: the foreign key {} has Postgres change a column that a signature covers, \
             and sign nothing, so that the row counts no more. Leave out its `ON DELETE SET …` \
             and `ON UPDATE …`, and change the column in the code, which signs the row",
            self.name
        );
    }

    /// Whether, as a key of the table of `list`, it refers to the row of
    /// `signed` whose list it is.
    fn refers_to_its_row(&self, list: &SignedList, signed: &str) -> bool {
        let mut columns = self.columns.iter().zip(&self.refers_to_columns);
        self.refers_to == signed && columns.any(|(column, id)| column == list.owner && id == "id")
    }

    /// Whether, as a key of the table of `list`, it deletes the list of a row
    /// of `signed` as that row goes, whatever deletes it, and all of it.
    fn goes_with_row(&self, list: &SignedList, signed: &str) -> bool {
        self.cascades() && !self.skips_nulls && self.refers_to_its_row(list, signed)
    }

    /// Whether, as a key of the table of `list`, it deletes a list, and `key`,
    /// one of the signed table, the row that it belongs to, both as the same
    /// row of a third table is deleted.
    fn goes_beside(&self, list: &SignedList, key: &Self) -> bool {
        self.cascades()
            && key.cascades()
            && self.columns == [list.owner]
            && key.columns == ["id"]
            && self.refers_to == key.refers_to
            && self.refers_to_columns == key.refers_to_columns
    }

    /// Checks that it takes nothing off `list`, whose signatures are in the
    /// rows of `signed`, unless such a row goes, and its list with it. `keys`
    /// are those of `signed`.
    fn leaves_list(&self, list: &SignedList, signed: &str, keys: &[Self]) {
        let goes_too = keys.iter().any(|key| self.goes_beside(list, key));
        if !self.cascades() || self.goes_with_row(list, signed) || goes_too {
            return;
        }
        let (table, name, refers_to) = (list.table, &self.name, &self.refers_to);
        assert!(
            !self.refers_to_its_row(list, signed),
            "{table}: the foreign key {name} has Postgres empty a list as its row in {signed} is \
             deleted, but leave what has a null in one of the key's columns, which would be on \
             the list of a row that is gone. Make each of them `NOT NULL`, or the key `MATCH FULL`"
        );
        assert!(
            self.columns != [list.owner],
            "{table}: the foreign key {name} has Postgres empty a list as a row of {refers_to} is \
             deleted, and sign nothing, so that whose list it is counts no more: its row is in \
             {signed}, and stays. Have the key refer to the `id` of that table, or leave out its \
             `ON DELETE CASCADE`"
        );
        assert!(
            list.items_taken_off_first && self.has(list.item),
            "{table}: the foreign key {name} has Postgres take what is deleted off a list, and \
             sign nothing, so that whose list it is counts no more. Leave out its `ON DELETE \
             CASCADE`, and take it off in the code first: the text of `SignedList` has the \
             steps. Where a merged migration made the key, say that the code does so with \
             `SignedList::items_taken_off_first`"
        );
    }

    /// Checks that, where it deletes a row of `signed`, which holds nothing
    /// but whose lists it signs, what is on `list` goes as well. `keys` are
    /// those of the list's table.
    fn takes_list(&self, list: &SignedList, signed: &str, keys: &[Self]) {
        let mut keys = keys.iter();
        assert!(
            !self.cascades()
                || keys.any(|key| key.goes_with_row(list, signed) || key.goes_beside(list, self)),
            "{signed}: the foreign key {} has Postgres delete a row, and leave what is on its \
             list in {}, which nobody signs then: while APP_ENCRYPTION is on, the server would \
             not start. Have {}.{} refer to the `id` of {signed}, with `ON DELETE CASCADE`, or \
             leave that out here, and delete both in the code",
            self.name,
            list.table,
            list.table,
            list.owner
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
