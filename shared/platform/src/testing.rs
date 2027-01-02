//! Helpers for tests of Postgres adapters, and of what stands in front of
//! Postgres (feature `testing`).

// Helpers for tests: a panic here fails the test that called it, as it
// should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

pub mod pooler;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use kernel::{
    Action, Actor, AppError, Author, Change, ChangeFilter, Clock, PageRequest, SystemClock,
};
use sqlx::{
    AssertSqlSafe, Connection as _, PgConnection, PgPool,
    postgres::{PgDatabaseError, PgPoolOptions},
};
use tokio::runtime::{Handle, RuntimeFlavor};
use tracing::{
    Dispatch, dispatcher, field, instrument::WithSubscriber as _, level_filters::LevelFilter,
};
use tracing_subscriber::{
    Layer,
    layer::{Context, SubscriberExt as _},
    registry,
};
use uuid::Uuid;

use crate::{
    busy::OutOfTime,
    config::EncryptionMode,
    crypto::{
        EncryptedColumn, Encryption, Fingerprint, ModuleKeys, Protected, Replaced, SignedList,
        SignedTable, Tie,
    },
    database::{Database, list_changes, record_change},
    tenants::{Table, check_listed, keep_apart},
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

/// The login of a server with tenants, on every database of the tests' Postgres.
const SERVER: &str = "a_server_with_tenants";

/// `pool`'s database, as a server with tenants has it: its login does not own
/// the tables, and Postgres hides from it the rows of `tables` that are not of
/// whom the task works for ([`tenants::working_for`]). The reader may not
/// write, as that of [`with_read_only_reader`].
///
/// A contract test runs its adapter's checks in a tenant with
/// `with_tenants(&pool, TABLES).await.of_tenant(TenantId::generate())`.
///
/// The tests' own login has to be one that may make another, as a superuser
/// may.
///
/// [`tenants::working_for`]: crate::tenants::working_for
pub async fn with_tenants(pool: &PgPool, tables: &[Table]) -> Database {
    let ready = keep_apart(pool, tables).await;
    ready.expect("Postgres keeps the tables' rows apart");
    // Tests that run at once share the login, so the second to make it finds
    // it there. Each has a database of its own to give it rights in.
    let mut rights = format!(
        "DO $$ BEGIN CREATE ROLE {SERVER}; \
         EXCEPTION WHEN duplicate_object OR unique_violation THEN NULL; END $$;"
    );
    let schemas: BTreeSet<_> = tables
        .iter()
        .filter_map(|table| table.name().split_once('.'))
        .map(|(schema, _)| schema)
        .collect();
    for schema in schemas {
        rights += &format!(
            " GRANT USAGE ON SCHEMA {schema} TO {SERVER}; \
             GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA {schema} TO {SERVER};"
        );
    }
    let given = sqlx::raw_sql(AssertSqlSafe(rights)).execute(pool).await;
    given.expect("a login for the server");
    let as_the_server = |more: &[(&str, &str)]| {
        let options = (*pool.connect_options()).clone();
        let options = options.options([("role", SERVER)]).options(more.to_vec());
        PgPoolOptions::new()
            .max_connections(3)
            .connect_lazy_with(options)
    };
    Database::new(
        as_the_server(&[]),
        as_the_server(&[("default_transaction_read_only", "on")]),
    )
    .with_tenants()
}

/// Checks that `tables`, the list of a module, says whose rows each table of
/// its `schema` holds, and that each of tenants' has what keeps them apart
/// (ADR 0220). Run it on a database that the module's migrations have made.
pub async fn tables_are_listed(pool: &PgPool, schema: &str, tables: &[Table]) {
    let listed = check_listed(pool, schema, tables).await;
    if let Err(wrong) = listed.expect("Postgres says what the schema holds") {
        panic!("{wrong}");
    }
}

/// `pool`'s database, once somebody who can create an operator there has
/// chosen what a query finds by an id: the row `found`, whichever it asks for.
/// What an adapter reads then must not pass for the row that it asked for
/// (ADR 0182).
pub async fn that_finds_by_any_id(pool: &PgPool, found: Uuid) -> PgPool {
    let operator = format!(
        "CREATE SCHEMA theirs; \
         CREATE FUNCTION theirs.finds(uuid, uuid) RETURNS boolean LANGUAGE sql IMMUTABLE \
             AS $$ SELECT $1 OPERATOR(pg_catalog.=) '{found}' $$; \
         CREATE OPERATOR theirs.= (LEFTARG = uuid, RIGHTARG = uuid, FUNCTION = theirs.finds)"
    );
    let made = sqlx::raw_sql(AssertSqlSafe(operator)).execute(pool).await;
    made.expect("an operator of their own");
    let options = (*pool.connect_options())
        .clone()
        .options([("search_path", "theirs,pg_catalog")]);
    PgPoolOptions::new().connect_lazy_with(options)
}

/// `pool`'s database, with sessions that give up on a lock after a tenth of a
/// second, as those of `serve` do after 2 ([`LOCK_WAIT`]). So a test that
/// holds one for longer shows of a statement which may have to wait for it
/// that it says so itself.
///
/// [`LOCK_WAIT`]: crate::database::LOCK_WAIT
pub fn that_hardly_waits_for_locks(pool: &PgPool) -> PgPool {
    with_lock_timeout(pool, "100ms")
}

/// `pool`'s database, with sessions that give up on a lock after a second: for
/// [`is_a_common_read`], whose others give up before the one that waits.
pub fn that_waits_a_second_for_locks(pool: &PgPool) -> PgPool {
    with_lock_timeout(pool, "1s")
}

fn with_lock_timeout(pool: &PgPool, limit: &str) -> PgPool {
    let options = (*pool.connect_options())
        .clone()
        .options([("lock_timeout", limit)]);
    PgPoolOptions::new().connect_lazy_with(options)
}

/// Checks that `read`, which nearly every request does, is a [`CommonRead`]:
/// while somebody locks `table` in `pool`'s database, one at a time waits for
/// it, and the others fail without a connection. Its own sessions [wait for a
/// second](that_waits_a_second_for_locks).
///
/// [`CommonRead`]: crate::database::CommonRead
pub async fn is_a_common_read<T>(
    pool: &PgPool,
    table: &str,
    read: impl AsyncFn() -> Result<T, AppError>,
) {
    let without_asking = |answer: Result<T, AppError>| {
        let error = answer.err().expect("the table is locked");
        let source = std::error::Error::source(&error);
        source.is_some_and(|source| source.is::<OutOfTime>())
    };
    read().await.map(drop).expect("nobody has locked it yet");
    let mut holder = pool.begin().await.expect("a transaction");
    // The table's name is from the test.
    let lock = sqlx::raw_sql(AssertSqlSafe(format!("LOCK TABLE {table}")));
    lock.execute(&mut *holder).await.expect("the lock");

    assert!(!without_asking(read().await), "the first waits");
    let (one, other) = tokio::join!(read(), read());
    let failed = [one, other].map(without_asking);
    assert_ne!(failed[0], failed[1], "one of two waits");

    holder.rollback().await.expect("the lock goes");
    read().await.map(drop).expect("it can be read again");
}

/// Does `work`, and returns what came of it with the statements that it ran,
/// each as it is, in their order: for a test that something takes the same
/// for whoever asks, such as a look for an address that nobody has (ADR
/// 0146). A transaction's `COMMIT` is one of them, but sqlx logs no `BEGIN`.
/// Without those of a task that it spawns, and without what sqlx asks for
/// itself ([`SQLX_LOOKS_UP_A_TYPE`]).
pub async fn statements_of<T>(work: impl Future<Output = T>) -> (T, Vec<String>) {
    let log = StatementLog::new();
    let done = work.with_subscriber(log.dispatch.clone()).await;
    (done, log.take())
}

/// The same, with those of the tasks that it spawns: for a test that counts
/// all that a request asks of the database (ADR 0235). What other tests run
/// beside it is not among them, nor is what such a task runs once `work` is
/// done.
///
/// # Panics
///
/// On a runtime of several threads, where a task could run one unseen:
/// `#[tokio::test]` makes one of a single thread.
pub async fn every_statement_of<T>(work: impl Future<Output = T>) -> (T, Vec<String>) {
    assert_eq!(
        Handle::current().runtime_flavor(),
        RuntimeFlavor::CurrentThread,
        "a task on another thread would run its statements unseen"
    );
    let log = StatementLog::new();
    // For the thread, which every task of its runtime runs on.
    let logging = dispatcher::set_default(&log.dispatch);
    let done = work.await;
    drop(logging);
    (done, log.take())
}

/// Where sqlx logs the statements that run while `dispatch` is there.
struct StatementLog {
    dispatch: Dispatch,
    ran: Arc<Mutex<Vec<String>>>,
    _another: Dispatch,
}

impl StatementLog {
    fn new() -> Self {
        let ran = Arc::new(Mutex::new(Vec::new()));
        Self {
            // While there is one subscriber, tracing takes the thread that
            // logs a thing first to speak for all, and that of another test
            // has none. So there are two from the start, of which this one
            // wants nothing.
            _another: Dispatch::new(registry().with(LevelFilter::OFF)),
            dispatch: Dispatch::new(registry().with(Statements(ran.clone()))),
            ran,
        }
    }

    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.ran.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// How sqlx's own statement starts that looks up a type which Postgres does
/// not have by itself, such as an enum of a module's. Each connection runs it
/// when it first meets one, so which request it falls to is chance.
const SQLX_LOOKS_UP_A_TYPE: &str = "SELECT pg_type.oid,";

/// Keeps the statements that sqlx logs, but for its own.
struct Statements(Arc<Mutex<Vec<String>>>);

impl<S: tracing::Subscriber> Layer<S> for Statements {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() != "sqlx::query" {
            return;
        }
        let mut statement = Statement::default();
        event.record(&mut statement);
        // sqlx leaves out the whole of one that is as short as its summary.
        let text = [statement.whole, statement.summary]
            .into_iter()
            .find(|text| !text.is_empty());
        let text = text.expect("sqlx logs the statement");
        if text.starts_with(SQLX_LOOKS_UP_A_TYPE) {
            return;
        }
        let mut ran = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        ran.push(text);
    }
}

/// A statement, as sqlx logs one.
#[derive(Default)]
struct Statement {
    summary: String,
    whole: String,
}

impl field::Visit for Statement {
    fn record_str(&mut self, field: &field::Field, value: &str) {
        match field.name() {
            "summary" => value.clone_into(&mut self.summary),
            "db.statement" => value.trim().clone_into(&mut self.whole),
            _ => {}
        }
    }

    fn record_debug(&mut self, _: &field::Field, _: &dyn fmt::Debug) {}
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

/// As [`module_keys`], for what encrypts and has no database of its own, such
/// as a queue on a broker: with one version of the key, which serves for ten
/// minutes.
pub fn module_keys_without_a_database(
    module: &'static str,
    protected: impl Into<Protected>,
) -> ModuleKeys {
    // Nobody answers there, and a test asks in vain only for a version that
    // is not at hand.
    let nowhere = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(100))
        .connect_lazy("postgres://localhost:1/nowhere");
    let nowhere = nowhere.expect("a database's URL");
    unread_module_keys(&nowhere, module, protected).changed_in_memory()
}

/// The versions of the key that `keys` has at hand, for an instance whose
/// `APP_ENCRYPTION` is `mode`.
pub fn in_mode(keys: &ModuleKeys, mode: EncryptionMode) -> ModuleKeys {
    keys.in_mode(mode)
}

/// The same key once it was changed, without a database: with a new version,
/// and each before it retired.
pub fn changed(keys: &ModuleKeys) -> ModuleKeys {
    keys.changed_in_memory()
}

/// The versions of the key that `keys` has at hand, for an instance whose
/// settings lack the root key that they are locked with, as one that was left
/// out when the root key was changed.
pub fn without_the_root_key(keys: &ModuleKeys) -> ModuleKeys {
    keys.locked_in_memory()
}

/// Checks that `module`'s migrations made what its list of encrypted
/// columns needs (ADR 0180): the table of its keys, `<module>.data_keys`,
/// that of its changes, `<module>.changes`, which records each version of its
/// key (ADR 0181), and in each table on the list an id, a `key_version` with
/// an index, the columns themselves, and what they are tied to. Where one
/// takes the place of a readable column, an index finds the rows in which
/// that one holds a text, and a trigger empties the encrypted one where a
/// release from before changes that one alone, or changes what the value is
/// tied to and the readable one holds it too
/// ([`EncryptedColumn::in_place_of`]), unless another trigger of the table
/// refuses that change to everybody. Where rows are found by its value, its
/// fingerprint has an index, and so has the readable column, and both are
/// unique where the value is. What a value is tied to is of a type whose bytes
/// the code can give as Postgres sends them, no foreign key changes it behind
/// the code's back, and no name needs quotes. Each module that encrypts a
/// column runs it in its Postgres tests.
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
        fingerprint,
        ties,
    } in columns
    {
        let mut names = vec![*id, *name, "key_version"];
        names.extend(replaces.map(|replaced| replaced.name));
        names.extend(fingerprint.map(|fingerprint| fingerprint.name));
        names.extend(mark.map(|mark| mark.column));
        names.extend(*ties);
        assert_plain(pool, &[*table]).await;
        assert_plain(pool, &names).await;
        assert_type(pool, table, id, &["uuid not null"]).await;
        assert_type(pool, table, "key_version", &["integer", "integer not null"]).await;
        assert_index(pool, table, "key_version", None).await;
        assert_type(pool, table, name, &["bytea", "bytea not null"]).await;
        if let Some(Replaced { name, nullable }) = replaces {
            // Each as Postgres writes it.
            let (type_, holds_a_value) = if *nullable {
                ("text", format!("({name} IS NOT NULL)"))
            } else {
                ("text not null", format!("({name} <> ''::text)"))
            };
            assert_type(pool, table, name, &[type_]).await;
            assert_index(pool, table, id, Some(&holds_a_value)).await;
            if let Some(Fingerprint {
                name: fingerprint,
                same,
                unique,
            }) = fingerprint
            {
                assert_type(pool, table, fingerprint, &["bytea"]).await;
                for key in [(*fingerprint).to_owned(), same.in_sql(name)] {
                    if *unique {
                        assert_unique(pool, table, &key).await;
                    } else {
                        assert_index(pool, table, &key, None).await;
                    }
                }
            }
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
    let tables: BTreeSet<&str> = columns.iter().map(|column| column.table).collect();
    for table in tables {
        assert_no_value_outlives_its_readable_one(pool, table, columns).await;
    }

    // One instance makes the key, and another reads it.
    let keys = module_keys(pool, module, columns, EncryptionMode::On).await;
    let other = module_keys(pool, module, columns, EncryptionMode::On).await;
    let column = columns.first().expect("a list of columns");
    let ties: Vec<Tie<'_>> = column.ties.iter().map(|tie| (*tie, None)).collect();
    let id = Uuid::now_v7();
    let key = keys.to_write().await.expect("the key");
    let row = key.row_anew(id).tied_to(&ties);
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
    // What finds a row knows each of its columns.
    for mode in [
        EncryptionMode::On,
        EncryptionMode::Both,
        EncryptionMode::Off,
    ] {
        let keys = module_keys(pool, module, columns, mode).await;
        for column in columns.iter().filter(|column| column.fingerprint.is_some()) {
            let found = keys.find(column, "nobody's").await.expect("an answer");
            assert!(found.is_empty(), "nobody has it");
        }
    }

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

/// What a row holds in some of its columns, by their names, as text.
type Held = BTreeMap<String, Option<String>>;

/// Checks that `table` has the trigger that those of `columns` need which take
/// a readable one's place ([`EncryptedColumn::in_place_of`]), by what it does
/// to a row: in a copy of the table without its constraints, which goes with
/// the transaction.
async fn assert_no_value_outlives_its_readable_one(
    pool: &PgPool,
    table: &str,
    columns: &[EncryptedColumn],
) {
    let columns: Vec<_> = columns.iter().filter(|of| of.table == table).collect();
    let mut may_be_null = BTreeSet::new();
    for tie in columns.iter().flat_map(|column| column.ties) {
        if !type_of(pool, table, tie).await.ends_with(" not null") {
            may_be_null.insert(*tie);
        }
    }
    let mut tx = pool.begin().await.expect("begin");
    copy_as_tried(&mut tx, table).await;
    for column in &columns {
        let Some(replaced) = column.replaces else {
            continue;
        };
        let tried = Tried {
            table,
            column,
            replaced,
            others: columns
                .iter()
                .copied()
                .filter(|other| other.name != column.name)
                .collect(),
        };
        tried.goes_with_its_readable_one(&mut tx).await;
        for tie in column.ties {
            let may_be_null = may_be_null.contains(tie);
            tried.goes_with_its_tie(&mut tx, tie, may_be_null).await;
        }
    }
    tx.rollback().await.expect("the copy is gone");
}

/// Two values of an encrypted column, or of a fingerprint: a value encrypted
/// anew is never the same.
const FIRST: Option<&str> = Some("\\x01");
const SECOND: Option<&str> = Some("\\x02");

/// An encrypted column that takes a readable one's place, whose trigger is
/// tried on rows of the table `tried`.
struct Tried<'c> {
    table: &'c str,
    column: &'c EncryptedColumn,
    replaced: Replaced,
    /// The others of the table.
    others: Vec<&'c EncryptedColumn>,
}

impl Tried<'_> {
    /// What is made of a value of `column`, by the names of its columns.
    fn made_of(column: &EncryptedColumn) -> impl Iterator<Item = &'static str> {
        let fingerprint = column.fingerprint.map(|found| found.name);
        [Some(column.name), fingerprint].into_iter().flatten()
    }

    /// A row whose readable column holds `text`, with `own` for what is made
    /// of it, and `others` for what is made of the others' values, which are
    /// encrypted alone.
    fn row(
        &self,
        text: Option<&str>,
        version: Option<&str>,
        own: Option<&str>,
        others: Option<&str>,
    ) -> Held {
        let own = Self::made_of(self.column).map(|name| (name, own));
        let made = self.others.iter().flat_map(|other| Self::made_of(other));
        let readable = self.others.iter().filter_map(|other| other.replaces);
        [(self.replaced.name, text), ("key_version", version)]
            .into_iter()
            .chain(own)
            .chain(made.map(|name| (name, others)))
            .chain(readable.map(|readable| (readable.name, readable.emptied())))
            .map(|(name, value)| (name.to_owned(), value.map(str::to_owned)))
            .collect()
    }

    /// Where a release from before changes the readable column alone, what was
    /// encrypted goes.
    async fn goes_with_its_readable_one(&self, conn: &mut PgConnection) {
        let (table, name) = (self.table, self.replaced.name);
        let none = self.replaced.emptied();
        for (before, after) in [
            (Some("before"), Some("after")),
            (Some("before"), none),
            (none, Some("after")),
        ] {
            let encrypted = self.row(before, Some("1"), FIRST, FIRST);
            let alone = Held::from([(name.to_owned(), after.map(str::to_owned))]);
            let version = (!self.others.is_empty()).then_some("1");
            assert_eq!(
                self.once_updated(conn, &encrypted, &alone).await,
                self.row(after, version, None, FIRST),
                "{table}: a release from before writes {name} alone. What was made of the value \
                 before has to go then, or it would count again, and key_version too once it \
                 says nothing. The table needs a trigger for that, as {} has one",
                kernel::document!(
                    "docs/guides/encrypt-sensitive-data.md#encrypt-a-column-that-holds-readable-values-already"
                )
            );

            // As this release writes it, encrypted anew; and with `off`.
            let anew = self.row(after, Some("2"), SECOND, SECOND);
            let readable = self.row(after, Some("0"), None, None);
            let never_encrypted = self.row(before, Some("0"), None, None);
            for (row, update) in [
                (&encrypted, &anew),
                (&encrypted, &readable),
                (&never_encrypted, &readable),
            ] {
                assert_eq!(
                    self.once_updated(conn, row, update).await,
                    *update,
                    "{table}: a trigger changes what is written together with {name}"
                );
            }
        }
    }

    /// As [`once_updated`], for a change of the readable column, which no
    /// trigger may refuse: `both` fills it, and `on` empties it.
    async fn once_updated(&self, conn: &mut PgConnection, row: &Held, update: &Held) -> Held {
        let updated = once_updated(conn, row, update).await;
        updated.unwrap_or_else(|refused| {
            let (table, name) = (self.table, self.replaced.name);
            panic!("{table}: a trigger refuses that {name} changes: {refused}")
        })
    }

    /// Where a release from before changes `tie` alone, which the value is
    /// tied to, what was encrypted opens no more. So it goes where the
    /// readable column holds the value too, and stays where it holds none.
    /// Unless the table refuses the change to everybody, as one may that
    /// keeps each row its owner's.
    async fn goes_with_its_tie(&self, conn: &mut PgConnection, tie: &str, may_be_null: bool) {
        let (table, name, encrypted) = (self.table, self.replaced.name, self.column.name);
        // Each type that a value can be tied to holds these.
        let (one, other) = (
            Some("0193b7a0-0000-7000-8000-000000000001"),
            Some("0193b7a0-0000-7000-8000-000000000002"),
        );
        let mut changes = vec![(one, other)];
        if may_be_null {
            changes.extend([(one, None), (None, other)]);
        }
        // An empty text is a value where the column may be null.
        let mut texts = vec![Some("before"), Some("")];
        if self.replaced.nullable {
            texts.push(None);
        }
        for (before, after) in changes {
            let beside = |tied: Option<&str>, mut row: Held| {
                row.insert(tie.to_owned(), tied.map(str::to_owned));
                row
            };
            for text in &texts {
                let is_readable_too = self.replaced.value(*text).is_some();
                let held = beside(before, self.row(*text, Some("1"), FIRST, FIRST));
                let own = if is_readable_too { None } else { FIRST };
                let mut left = beside(after, self.row(*text, Some("1"), own, FIRST));
                // Where it is the readable column of another encrypted one,
                // that one goes with it.
                for other in self.others.iter().filter(|other| other.stands_for(tie)) {
                    left.extend(Self::made_of(other).map(|name| (name.to_owned(), None)));
                }
                let mut made = [self.column].into_iter().chain(self.others.iter().copied());
                if made.all(|column| left[column.name].is_none()) {
                    left.insert("key_version".to_owned(), None);
                }
                let alone = Held::from([(tie.to_owned(), after.map(str::to_owned))]);
                // What the table refuses, no release does.
                let updated = once_updated(conn, &held, &alone).await;
                let found = updated.unwrap_or_else(|_| left.clone());
                if is_readable_too {
                    assert_eq!(
                        found,
                        left,
                        "{table}: a release from before changes {tie} alone, which the value of \
                         {encrypted} is tied to, so that it opens no more. It has to go then, \
                         since {name} holds the value too, which would not count beside it \
                         either, and key_version once it says nothing. The table's trigger has \
                         to do that, as the one in {} does",
                        kernel::document!(
                            "docs/guides/encrypt-sensitive-data.md#encrypt-a-column-that-holds-readable-values-already"
                        )
                    );
                } else {
                    assert_eq!(
                        found,
                        left,
                        "{table}: a trigger takes away what {encrypted} holds where {tie} \
                         changes, though {name} does not hold the value. It has to stay, and \
                         opens no more, or the value would be gone, and nobody would be told. \
                         {} has a trigger that leaves it",
                        kernel::document!(
                            "docs/guides/encrypt-sensitive-data.md#encrypt-a-column-that-holds-readable-values-already"
                        )
                    );
                }

                // As this release writes it, encrypted anew; and with `off`.
                for update in [
                    beside(after, self.row(*text, Some("2"), SECOND, SECOND)),
                    beside(after, self.row(*text, Some("0"), None, None)),
                ] {
                    let updated = once_updated(conn, &held, &update).await;
                    assert_eq!(
                        updated.unwrap_or_else(|_| update.clone()),
                        update,
                        "{table}: a trigger changes what is written together with {tie}"
                    );
                }
            }
        }
    }
}

/// Makes the temporary table `tried` of the columns of `table`, any of which
/// but `key_version` may be null if it could not, with the triggers that may
/// change a row which an `UPDATE` is about to write.
async fn copy_as_tried(conn: &mut PgConnection, table: &str) {
    let copy = format!("CREATE TEMPORARY TABLE tried (LIKE {table}) ON COMMIT DROP");
    sqlx::query(AssertSqlSafe(copy))
        .execute(&mut *conn)
        .await
        .expect("a copy of the table");
    // Of a trigger's type, 1 is `FOR EACH ROW`, 2 `BEFORE` and 16 `UPDATE`.
    let edits: Vec<String> = sqlx::query_scalar(
        "SELECT format('ALTER TABLE tried ALTER COLUMN %I DROP NOT NULL', attname) \
         FROM pg_attribute \
         WHERE attrelid = 'pg_temp.tried'::regclass AND attnum > 0 AND attnotnull \
           AND attname <> 'key_version' \
         UNION ALL \
         SELECT replace(pg_get_triggerdef(oid), ' ON ' || $1 || ' ', ' ON pg_temp.tried ') \
         FROM pg_trigger \
         WHERE tgrelid = $1::regclass AND NOT tgisinternal AND tgenabled IN ('O', 'A') \
           AND (tgtype & 19) = 19",
    )
    .bind(table)
    .fetch_all(&mut *conn)
    .await
    .expect("the table's triggers");
    for edit in edits {
        sqlx::query(AssertSqlSafe(edit.clone()))
            .execute(&mut *conn)
            .await
            .expect(&edit);
    }
}

/// What a row of `tried` that held `row` holds in the same columns after an
/// `UPDATE` that sets what `update` says. Where a trigger of the table refuses
/// that ([`is_a_refusal`]), what it says, and nothing has changed.
async fn once_updated(conn: &mut PgConnection, row: &Held, update: &Held) -> Result<Held, String> {
    let written = |value: &Option<String>| {
        let value = value.as_ref();
        value.map_or("NULL".to_owned(), |value| format!("'{value}'"))
    };
    let names: Vec<&str> = row.keys().map(String::as_str).collect();
    let values: Vec<String> = row.values().map(written).collect();
    let set: Vec<String> = update
        .iter()
        .map(|(name, value)| format!("{name} = {}", written(value)))
        .collect();
    for statement in [
        "DELETE FROM tried".to_owned(),
        format!(
            "INSERT INTO tried ({}) VALUES ({})",
            names.join(", "),
            values.join(", ")
        ),
    ] {
        sqlx::query(AssertSqlSafe(statement.clone()))
            .execute(&mut *conn)
            .await
            .expect(&statement);
    }
    let update = format!("UPDATE tried SET {}", set.join(", "));
    // A savepoint: an error would end the whole transaction.
    let mut trial = conn.begin().await.expect("a savepoint");
    let updated = sqlx::query(AssertSqlSafe(update.clone()))
        .execute(&mut *trial)
        .await;
    if let Err(error) = updated {
        let said = format!("{update}: {error:?}");
        assert!(is_a_refusal(&error), "{said}");
        trial.rollback().await.expect("nothing has changed");
        return Err(said);
    }
    trial.commit().await.expect("the row is written");
    let held: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT field.name, field.value \
         FROM tried, jsonb_each_text(to_jsonb(tried)) AS field (name, value)",
    )
    .fetch_all(conn)
    .await
    .expect("the row");
    let of_the_row = held.into_iter().filter(|(name, _)| row.contains_key(name));
    Ok(of_the_row.collect())
}

/// Whether a trigger raised `error` to refuse a change: with the code that
/// `RAISE EXCEPTION` has by itself, or one of class 23, as a constraint has. A
/// trigger with a mistake in it fails with another. Postgres names the
/// function that raised an error, and none for one of the table's own: as
/// where a trigger empties a `key_version` that may not be null, which stops
/// what a release from before writes.
fn is_a_refusal(error: &sqlx::Error) -> bool {
    let error = error.as_database_error();
    let error = error.and_then(|error| error.try_downcast_ref::<PgDatabaseError>());
    error.is_some_and(|error| {
        let refuses = error.code() == "P0001" || error.code().starts_with("23");
        refuses && error.r#where().is_some()
    })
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

/// The trigger that `table` needs for `columns`, all the encrypted ones that
/// it has, as a module's migration makes it: for the tests of this crate.
#[cfg(test)]
pub(crate) fn the_trigger_for(table: &str, columns: &[EncryptedColumn]) -> [String; 2] {
    let columns = || columns.iter().filter(|column| column.table == table);
    let (mut drops, mut fires_on) = (String::new(), BTreeSet::new());
    for column in columns() {
        let EncryptedColumn { name, ties, .. } = column;
        let Some(replaced) = column.replaces else {
            continue;
        };
        let changes = |name: &str| format!("NEW.{name} IS DISTINCT FROM OLD.{name}");
        let tied: Vec<String> = ties.iter().map(|tie| changes(tie)).collect();
        // It opens no more, and the readable one holds the value too.
        let or_a_tie_does = if tied.is_empty() {
            String::new()
        } else {
            format!(
                " OR (NEW.{} AND ({}))",
                replaced.holds_a_value(),
                tied.join(" OR ")
            )
        };
        let fingerprint = column
            .fingerprint
            .map(|Fingerprint { name, .. }| format!("NEW.{name} := NULL; "))
            .unwrap_or_default();
        drops.push_str(&format!(
            "IF NEW.{name} = OLD.{name} AND ({}{or_a_tie_does}) THEN \
                 NEW.{name} := NULL; {fingerprint}dropped := TRUE; \
             END IF; ",
            changes(replaced.name),
        ));
        fires_on.insert(replaced.name);
        fires_on.extend(*ties);
    }
    let made: Vec<String> = columns()
        .map(|column| format!("NEW.{}", column.name))
        .collect();
    let fires_on: Vec<&str> = fires_on.into_iter().collect();
    let function = format!("{table}_drop_the_value_before");
    [
        format!(
            "CREATE FUNCTION {function}() RETURNS trigger LANGUAGE plpgsql AS $$ \
             DECLARE dropped BOOLEAN := FALSE; \
             BEGIN \
                 {drops} \
                 IF dropped AND num_nonnulls({}) = 0 THEN NEW.key_version := NULL; END IF; \
                 RETURN NEW; \
             END; $$",
            made.join(", ")
        ),
        format!(
            "CREATE TRIGGER drop_the_value_before BEFORE UPDATE OF {} ON {table} \
             FOR EACH ROW EXECUTE FUNCTION {function}()",
            fires_on.join(", ")
        ),
    ]
}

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
            column.replaces.map(|readable| readable.name),
            column.fingerprint.map(|fingerprint| fingerprint.name),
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
/// over every row, begins with `key`, a column or an expression as Postgres
/// writes it.
async fn assert_index(pool: &PgPool, table: &str, key: &str, condition: Option<&str>) {
    let found: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_index \
                        WHERE indrelid = $1::regclass AND indisvalid \
                          AND pg_get_indexdef(indexrelid, 1, true) = $2 \
                          AND pg_get_expr(indpred, indrelid) IS NOT DISTINCT FROM $3)",
    )
    .bind(table)
    .bind(key)
    .bind(condition)
    .fetch_one(pool)
    .await
    .expect("the table's indexes");
    let of = condition.unwrap_or("every row");
    assert!(found, "{table} has an index on {key} of {of}");
}

/// Checks that no two rows of `table` can have the same `key`, a column or an
/// expression as Postgres writes it.
async fn assert_unique(pool: &PgPool, table: &str, key: &str) {
    let found: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_index \
                        WHERE indrelid = $1::regclass AND indisvalid AND indisunique \
                          AND indnkeyatts = 1 AND indpred IS NULL \
                          AND pg_get_indexdef(indexrelid, 1, true) = $2)",
    )
    .bind(table)
    .bind(key)
    .fetch_one(pool)
    .await
    .expect("the table's indexes");
    assert!(found, "{table} has a unique index on {key} of every row");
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
        Database::from(pool.clone()).reader(),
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
