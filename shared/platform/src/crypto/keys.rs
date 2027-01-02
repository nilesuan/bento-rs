//! A module's key: its versions, in the module's table `data_keys`, and
//! what encrypts and opens a row's values with them.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, OnceLock, PoisonError, RwLock},
    time::Duration,
};

use kernel::{AppError, Author, Change, Clock, SystemClock};
use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Meter},
};
use sqlx::{PgConnection, Postgres, QueryBuilder, Transaction, migrate::Migrator};
use tokio::{sync::Mutex, time::Instant};
use uuid::Uuid;

use super::{
    Claimed, ColumnName, EncryptedColumn, Encryption, Protected, SignedTable, Unopened, Why,
    cipher::{DataKey, DataSecret, Place, Standing},
    names_no_tenant,
    renew::Tending,
};
use crate::{
    config::EncryptionMode,
    database::{Database, record_change_in},
};

/// How long an instance goes by the versions that it has read. So it writes
/// with a new version, and counts out a retired one, within this time.
const RECENT: Duration = Duration::from_secs(60);

/// How long it goes on by them when it cannot read them again, as while the
/// database is away. No version is retired sooner than an hour after the
/// last row used it, so nothing is encrypted with a retired one.
const USABLE: Duration = Duration::from_secs(10 * 60);

/// How long nobody asks the database for the versions again after it did not
/// give them, while those at hand are usable. Whoever opens one value after
/// another, such as a claim on a broker, would wait for it each time.
const NOT_ASKED_AGAIN_FOR: Duration = Duration::from_secs(10);

/// How long a [`Sealer`] encrypts and signs after the versions that it goes
/// by were read. A task that kept one for longer, or that was held up, would
/// go on with a version that may be retired by the time its rows are saved,
/// and they would not count.
const SEALS_FOR: Duration = Duration::from_secs(30 * 60);

/// Begins a read of the versions. Postgres ends it by itself once it has
/// waited 2 seconds, as for a lock: whoever waits for it can mostly go on
/// with the versions read before.
const BEGIN_READ: &str = "BEGIN READ ONLY; \
     SET LOCAL statement_timeout = '2s'; \
     SET LOCAL idle_in_transaction_session_timeout = '2s'";

/// How long that read may take from here, the wait for a connection
/// included: a little longer than the 5 seconds that the pool waits for one
/// and the 2 of [`BEGIN_READ`], whose own errors say what is wrong. So a
/// connection that a failover left silent does not keep the next reads
/// waiting behind it.
const READ_WITHIN: Duration = Duration::from_millis(7_500);

/// The rows that no version encrypted or signed.
pub(super) const NONE: &str = "(key_version IS NULL OR key_version <= 0)";

/// Begins a transaction that makes a version of a key. Postgres ends it by
/// itself once it has waited 5 seconds, as for a lock, for which the session
/// allows less ([`LOCK_WAIT`](crate::database::LOCK_WAIT)).
const BEGIN_MAKE: &str = "BEGIN; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL statement_timeout = '5s'; \
     SET LOCAL idle_in_transaction_session_timeout = '5s'";

/// As [`BEGIN_MAKE`], for one that changes a version, or writes rows anew.
/// Where a table has row policies that bind the login, Postgres gives an
/// error, and does not go on without the rows that they hide. A start needs
/// none of them, so it does not end there. And no trigger waits for the end
/// of the transaction, by when nobody reads any more what it made of a row.
const BEGIN_CHANGE: &str = "BEGIN; \
     SET CONSTRAINTS ALL IMMEDIATE; \
     SET LOCAL row_security = off; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL statement_timeout = '5s'; \
     SET LOCAL idle_in_transaction_session_timeout = '5s'";

/// As [`BEGIN_CHANGE`], where the tables have row policies: Bento's own, which
/// hide nothing from a transaction for every tenant. A server with tenants
/// starts only where a table has no other ([`tenants::check_apart`]).
///
/// [`tenants::check_apart`]: crate::tenants::check_apart
const BEGIN_CHANGE_ACROSS_TENANTS: &str = "BEGIN; \
     SET CONSTRAINTS ALL IMMEDIATE; \
     SET LOCAL lock_timeout = 0; \
     SET LOCAL statement_timeout = '5s'; \
     SET LOCAL idle_in_transaction_session_timeout = '5s'";

/// The key of one module, which encrypts the values of the columns on the
/// module's list, and opens them, and signs the rows of the tables on its
/// other list, and checks them.
///
/// It has numbered versions, each a row of the module's table `data_keys`,
/// locked with the root key. The newest encrypts and signs, and each row says
/// which one did, so that an old and a new version work side by side.
///
/// Cloning is cheap: clones share the versions that they have read.
#[derive(Clone)]
pub struct ModuleKeys(pub(super) Arc<Inner>);

pub(super) struct Inner {
    pub(super) module: &'static str,
    pub(super) database: Database,
    pub(super) protected: Protected,
    pub(super) encryption: Encryption,
    /// The module's migrations, as this program has them.
    migrations: OnceLock<&'static Migrator>,
    /// Counts what does not count.
    refused: Counter<u64>,
    at_hand: RwLock<Arc<Versions>>,
    /// Held while a task reads the versions through the pool, so that one
    /// does it for all. Holds how the last read failed, and when.
    reading: Mutex<Option<(Instant, KeysError)>>,
    /// What the worker that goes over the rows remembers of its last time.
    pub(super) tending: Mutex<Tending>,
}

/// Shows no key.
impl fmt::Debug for ModuleKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModuleKeys")
            .field("module", &self.0.module)
            .field("encryption", &self.0.encryption)
            .finish_non_exhaustive()
    }
}

/// The versions of a module's key, as `data_keys` held them.
pub(super) struct Versions {
    /// When the read began.
    read_at: Instant,
    pub(super) found: BTreeMap<i32, Version>,
}

pub(super) enum Version {
    Open(Standing, Arc<DataKey>),
    /// No root key in the settings opens it.
    Locked {
        /// Whether the table says that it was retired. Only what is locked
        /// in proves it, but nobody misses a version that is not in use.
        retired: bool,
    },
}

impl Versions {
    /// The newest that still counts: the one to encrypt with.
    pub(super) fn newest(&self) -> Option<(i32, &Arc<DataKey>)> {
        self.found
            .iter()
            .rev()
            .find_map(|(number, version)| match version {
                Version::Open(Standing::Live, key) => Some((*number, key)),
                _ => None,
            })
    }

    /// The highest number that one has, whether it opens or not.
    pub(super) fn last(&self) -> Option<i32> {
        self.found.keys().next_back().copied()
    }

    /// The number of the version to make next. `None` after the last that a
    /// column holds.
    fn next_number(&self) -> Option<i32> {
        self.last().map_or(Some(1), |last| last.checked_add(1))
    }
}

/// Why a module's keys cannot be used. It shows no value.
#[derive(Debug, Clone, thiserror::Error)]
pub enum KeysError {
    #[error(
        "the {module} module has no table {module}.data_keys, which holds the keys that encrypt \
         its values: apply the migrations first, with the `migrate` command"
    )]
    NoTable { module: &'static str },
    #[error(
        "the {module} module has no table {module}.changes, which holds a record of each new \
         version of its key: apply the migrations first, with the `migrate` command. If none \
         makes that table, {} has the one to add",
        kernel::document!("docs/guides/add-a-module.md#7-record-who-changes-what")
    )]
    NoChanges { module: &'static str },
    #[error(
        "APP_ENCRYPTION_KEY is not the key that locked version {version} of the {module} \
         module's key, nor is any of APP_ENCRYPTION_PREVIOUS_KEYS. Set the one that this \
         database was used with: what that version encrypted opens with no other"
    )]
    WrongRootKey { module: &'static str, version: i32 },
    #[error(
        "APP_ENCRYPTION_KEY is not set, and version {version} of the {module} module's key is \
         locked with it. With APP_ENCRYPTION=off, values are stored readable from now on, but \
         those that are encrypted already still need it"
    )]
    NoRootKey { module: &'static str, version: i32 },
    #[error(
        "{column} has values that are not encrypted, which do not count while APP_ENCRYPTION is \
         on. If an earlier release or another APP_ENCRYPTION wrote them, set it to `both`: it \
         encrypts what is written, and still reads the others. Then encrypt what is there, with \
         `keys rotate --all`, and set it back: {} has the steps. If neither did, something else \
         put them into the database. Do not set `both` then, for no command either, since it \
         would count them: {} says how to start again",
        kernel::document!(
            "docs/guides/encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption"
        ),
        kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
    )]
    ReadableValues { column: ColumnName },
    #[error(
        "{table} has rows that are not signed, which do not count while APP_ENCRYPTION is on. If \
         an earlier release or another APP_ENCRYPTION wrote them, set it to `both`: it signs \
         what is written, and still counts the others. Then look at who is an admin, sign what \
         is there, with `keys rotate --all`, and set it back: {} has the steps. If neither did, \
         something else put them into the database. Do not set `both` then, for no command \
         either, since it would count them: {} has the SQL with which this starts again",
        kernel::document!(
            "docs/guides/encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption"
        ),
        kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
    )]
    UnsignedRows { table: &'static str },
    #[error(
        "{column} has values without a fingerprint, so nothing would find their rows. Give them \
         one with `keys rotate --all`, once no process runs any more of a release that writes \
         none: {} has the steps",
        kernel::document!("docs/guides/encrypt-sensitive-data.md#find-a-row-by-an-encrypted-value")
    )]
    NoFingerprint { column: ColumnName },
    #[error(
        "{list} has something for who has no row in {table}, which would sign it, so it does not \
         count while APP_ENCRYPTION is on. If an earlier release or another APP_ENCRYPTION wrote \
         it, set it to `both`: that signs what is written, and still counts the rest. Then look \
         at who is an admin, sign what is there, with `keys rotate --all`, and set it back: {} \
         has the steps. If neither did, something else put it into the database, or deleted the \
         row. Do not set `both` then, for no command either, since it would count what is there: \
         {} has the SQL with which this starts again",
        kernel::document!(
            "docs/guides/encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption"
        ),
        kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
    )]
    UnsignedList {
        list: &'static str,
        table: &'static str,
    },
    #[error(
        "{table} has rows that name a version of the {module} module's key which \
         {module}.data_keys does not hold. `keys check` names them. Somebody may have taken the \
         version out, or changed the rows' key_version: {} says what to do, and when to put the \
         version back from a backup",
        kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
    )]
    LostKey {
        module: &'static str,
        table: &'static str,
    },
    #[error(
        "{module}.data_keys holds no version of the {module} module's key that is in use: \
         nothing can be encrypted until it is restored"
    )]
    NoVersion { module: &'static str },
    #[error(
        "{module}.data_keys holds version {} of the {module} module's key, and there is none \
         after it. Bento counts them from 1, so somebody else put a version there that is far \
         above the others: find it with `keys list`, and delete its row",
        i32::MAX
    )]
    LastVersion { module: &'static str },
    #[error(
        "a newer release has changed the tables of the {module} module: \
         {module}._sqlx_migrations holds a migration that this build of the program does not \
         have. It may encrypt or sign what this one knows nothing of, and would leave behind, or \
         take for broken. Change the key, and check the rows, with that release, once every \
         process runs it"
    )]
    NewerTables { module: &'static str },
    #[error(
        "this database login may not read {module}._sqlx_migrations, which says whether a newer \
         release has changed the module's tables, and with it what its key encrypts and signs. \
         Have the role that runs the migrations grant it: GRANT SELECT ON \
         {module}._sqlx_migrations TO <this login>"
    )]
    HistoryRefused { module: &'static str },
    #[error("{column} is not on the list of columns that the {module} module encrypts")]
    NotListed {
        module: &'static str,
        column: ColumnName,
    },
    #[error("{table} is not on the list of tables that the {module} module signs")]
    TableNotListed {
        module: &'static str,
        table: &'static str,
    },
    #[error("the signature of a row of {table} covers no {column}, which the code gives for one")]
    NotSigned {
        table: &'static str,
        column: &'static str,
    },
    #[error("the signature of a row of {table} covers {column}, which the code does not give")]
    NotGiven {
        table: &'static str,
        column: &'static str,
    },
    #[error(
        "a query for rows of {table} selects {column}, which their signature does not cover, so \
         that somebody else may have written it. Leave it out, or put it on the list of the \
         table's columns, or, where nobody gains anything from changing it, name it in \
         OfSignedTable::UNSIGNED"
    )]
    NotCovered { table: &'static str, column: String },
    #[error(
        "a query for rows of {table} selects two columns called {column}: only one of them would \
         be checked"
    )]
    SelectedTwice { table: &'static str, column: String },
    #[error(
        "a row of {table} is to be locked or signed outside a transaction, where its lock would \
         end at once, and its signature not be saved together with what it covers"
    )]
    NoTransaction { table: &'static str },
    #[error(
        "not every signature of a row of {table} was saved: write a new row before its \
         signature, and give each row once"
    )]
    NotSaved { table: &'static str },
    #[error("the row {row} of {table} holds what the code cannot read: {source}")]
    Unreadable {
        table: &'static str,
        row: Uuid,
        source: Arc<sqlx::Error>,
    },
    #[error(
        "Postgres left rows of {table} as they were that were to be written anew, or made \
         something else of them, and gave no error"
    )]
    NotWritten { table: &'static str },
    #[error("not every table could be gone over to its end: {why}")]
    TablesLeft {
        /// Each of them, and what is in the way. It quotes no row.
        why: String,
    },
    #[error(
        "a query for rows of {table} by their ids gave one that it did not ask for, or did not \
         give each once. The table, or the way that Postgres compares two ids, is no longer what \
         the migrations made: look for a view in the table's place, and for an operator `=` or a \
         `search_path` that somebody has set for this database login"
    )]
    AnotherRow { table: &'static str },
    #[error(
        "no root key in the settings opens version {version} of the {module} module's key, which \
         is newer than those that do. What an older one encrypts or signs may no longer count, \
         so nothing is written: give this process the root key that locked that version, which \
         the others have, as APP_ENCRYPTION_KEY or in APP_ENCRYPTION_PREVIOUS_KEYS, and start it \
         again"
    )]
    NewerVersionLocked { module: &'static str, version: i32 },
    #[error("{column} takes the place of a readable column: write both, with `seal_in_place`")]
    InPlace { column: ColumnName },
    #[error("{column} takes no other column's place: write it with `seal`")]
    NotInPlace { column: ColumnName },
    #[error(
        "this value of {column} holds a NUL, which no text in Postgres can: it could not be \
         written while APP_ENCRYPTION is `both` or `off`, so it is refused with `on` as well"
    )]
    HoldsNul { column: ColumnName },
    #[error("{column} is tied to {tie}, which the code that writes it does not give")]
    NotTied {
        column: ColumnName,
        tie: &'static str,
    },
    #[error(
        "{column} is tied to {tie}, which is written anew whenever the module's key is: the value \
         would no longer open. Tie it to what only the module's own code changes, or, if it has \
         no fingerprint, to a readable column whose place an encrypted one takes that is tied to \
         nothing itself"
    )]
    WronglyTied {
        column: ColumnName,
        tie: &'static str,
    },
    #[error(
        "rows are found by {column}, which takes no readable column's place: name one with \
         `in_place_of_nullable`, which is searched while APP_ENCRYPTION is `both` or `off`"
    )]
    NothingReadable { column: ColumnName },
    #[error("{table} has two unique encrypted columns, and a row claims the value of one alone")]
    TwoUnique { table: &'static str },
    #[error(
        "{column} is unique in any letter case, on which Bento and Postgres do not agree for each \
         letter: with one APP_ENCRYPTION two rows could have what is one value with another. \
         Bring the value into one form in the domain, such as lower case, and say `Same::Exact`"
    )]
    UniqueInAnyCase { column: ColumnName },
    #[error(
        "nothing is found by {column}, which has no fingerprint: give it one with `found_by` or \
         `unique_by`"
    )]
    NotFoundBy { column: ColumnName },
    #[error("{column} may hold the same value in many rows: say `unique_by` where it may not")]
    NotUnique { column: ColumnName },
    #[error(
        "{column} is unique, and this value of it was not claimed for this row: write it with \
         the row that `claim` gives, in the same transaction"
    )]
    NotClaimed { column: ColumnName },
    #[error(
        "the {module} module's key has changed again and again while a row was looked for: try \
         again"
    )]
    Restless { module: &'static str },
    #[error(
        "the {module} module's key was taken more than {SEALS_FOR:?} ago, and may have been \
         replaced since: ask for it with `to_write` right before the transaction that writes the \
         rows"
    )]
    OldSealer { module: &'static str },
    #[error("the {module} module's keys could not be read or saved")]
    Database {
        module: &'static str,
        source: Arc<sqlx::Error>,
    },
    #[error(
        "the {module} module's database did not say within {READ_WITHIN:?} which versions its \
         key has"
    )]
    NoAnswer { module: &'static str },
}

impl From<KeysError> for AppError {
    fn from(error: KeysError) -> Self {
        Self::internal(error)
    }
}

/// Counts the rows and the values that were read and do not count, whatever
/// they were put there by.
fn refused(meter: &Meter) -> Counter<u64> {
    meter
        .u64_counter("crypto.refused")
        .with_unit("{item}")
        .with_description(
            "Rows and encrypted values that were read from the database and did not count, since \
             nothing shows that Bento wrote them, by table and reason: readable, unsigned, \
             missing_row, changed, retired_key, locked_key or unknown_key.",
        )
        .build()
}

impl ModuleKeys {
    /// The key of `module`, which encrypts and signs what is on the lists of
    /// `protected`, in `database`, the module's own. Makes its first version
    /// if it has none, and fails where going on would lose something: without
    /// the root key that locked a version in use, or while there are rows
    /// that would not count.
    ///
    /// Instances that start at the same moment end up with the same key: the
    /// first to save it wins, and the others read it.
    pub async fn start(
        module: &'static str,
        database: Database,
        protected: impl Into<Protected>,
        encryption: &Encryption,
    ) -> Result<Self, KeysError> {
        let keys = Self::unread(module, database, protected, encryption);
        if let Some(mistake) = keys.0.protected.mistake() {
            return Err(mistake);
        }
        let mut versions = keys.read_whole().await?;
        // Now, and not when the first new version is made, which may be a
        // year from now.
        keys.check_changes().await?;
        if encryption.mode() == EncryptionMode::On {
            keys.check_readable_values().await?;
            keys.check_unsigned_rows().await?;
            keys.check_lists_without_a_row().await?;
        }
        keys.check_fingerprints().await?;
        if versions.newest().is_none() && encryption.mode() != EncryptionMode::Off {
            keys.make(keys.next_number(&versions)?).await?;
            versions = keys.read_since(Instant::now(), None).await?;
            // Another instance may have made it, under another root key.
            keys.check(&versions).await?;
        }
        Ok(keys)
    }

    /// The versions that `data_keys` holds now, if each one in use opens, and
    /// every row's is among them. Fails otherwise: with the wrong root key,
    /// or without some of the versions, a new one would only hide the loss.
    pub(super) async fn read_whole(&self) -> Result<Arc<Versions>, KeysError> {
        let mut versions = self.read_since(Instant::now(), None).await?;
        self.check(&versions).await?;
        if self.lost(&versions).await?.is_some() {
            // Another instance may have made a version since, and written a
            // row with it.
            versions = self.read_since(Instant::now(), None).await?;
            self.check(&versions).await?;
            if let Some(table) = self.lost(&versions).await? {
                let module = self.0.module;
                return Err(KeysError::LostKey { module, table });
            }
        }
        Ok(versions)
    }

    /// As [`start`](Self::start), before it has asked the database: for an
    /// operator, who has to see what is there where a start would not go on.
    pub fn unread(
        module: &'static str,
        database: Database,
        protected: impl Into<Protected>,
        encryption: &Encryption,
    ) -> Self {
        Self(Arc::new(Inner {
            module,
            database,
            protected: protected.into(),
            encryption: encryption.clone(),
            migrations: OnceLock::new(),
            refused: refused(&global::meter(env!("CARGO_PKG_NAME"))),
            at_hand: RwLock::new(Arc::new(Versions {
                read_at: Instant::now(),
                found: BTreeMap::new(),
            })),
            reading: Mutex::new(None),
            tending: Mutex::new(Tending::default()),
        }))
    }

    /// The same key, which is changed, and whose rows are written anew, only
    /// while the module's database holds no migration that `migrations`
    /// lacks, by its history, `<module>._sqlx_migrations`.
    ///
    /// Otherwise a newer release has run there, and may encrypt or sign more
    /// than the lists that this program has. A row has one version for all
    /// that is encrypted in it: written anew here, a value that this program
    /// knows nothing of would be left to a version that its row no longer
    /// names, and be lost.
    #[must_use]
    pub fn with_migrations(self, migrations: &'static Migrator) -> Self {
        // Given twice, the first counts: both are the program's own.
        self.0.migrations.get_or_init(|| migrations);
        self
    }

    /// The number of the version to make after `versions`.
    pub(super) fn next_number(&self, versions: &Versions) -> Result<i32, KeysError> {
        let module = self.0.module;
        versions
            .next_number()
            .ok_or(KeysError::LastVersion { module })
    }

    /// The module whose key it is.
    pub fn module(&self) -> &'static str {
        self.0.module
    }

    /// Whether it encrypts and signs: `APP_ENCRYPTION`.
    pub fn mode(&self) -> EncryptionMode {
        self.0.encryption.mode()
    }

    /// Whether every version in use opens.
    pub(super) async fn check(&self, versions: &Versions) -> Result<(), KeysError> {
        for (version, found) in &versions.found {
            if !matches!(found, Version::Locked { retired: false }) {
                continue;
            }
            // While nothing is encrypted, one that no value needs is no loss:
            // so the root key can go once the values are readable.
            if self.mode() != EncryptionMode::Off || self.is_on_a_row(*version).await? {
                return Err(self.locked(*version));
            }
        }
        Ok(())
    }

    /// The tables with rows that count for less without the version that they
    /// name. While `APP_ENCRYPTION` is `off`, a signed row counts as it is.
    fn tables_that_need_it(&self) -> BTreeSet<&'static str> {
        let Protected { encrypted, .. } = self.0.protected;
        match self.mode() {
            EncryptionMode::Off => Protected::from(encrypted).tables(),
            EncryptionMode::On | EncryptionMode::Both => self.0.protected.tables(),
        }
    }

    /// Whether a row needs this version.
    async fn is_on_a_row(&self, version: i32) -> Result<bool, KeysError> {
        for table in self.tables_that_need_it() {
            if self.finds(table, "key_version = $1", &[version]).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Looks for the module's table of changes, which holds the record of
    /// each version that is made.
    pub(super) async fn check_changes(&self) -> Result<(), KeysError> {
        let module = self.0.module;
        let is_there: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(self.changes())
            .fetch_one(self.0.database.of_the_deployment().writer())
            .await
            .map_err(|error| self.failed(error))?;
        if is_there {
            Ok(())
        } else {
            Err(KeysError::NoChanges { module })
        }
    }

    /// The module's table of changes.
    pub(super) fn changes(&self) -> String {
        format!("{}.changes", self.0.module)
    }

    /// The action that a new version of the key is recorded as.
    pub(super) fn make_key(&self) -> String {
        format!("{}:MakeKey", self.0.module)
    }

    /// Why this version, which `data_keys` holds, does not open.
    pub(super) fn locked(&self, version: i32) -> KeysError {
        let module = self.0.module;
        match self.0.encryption.root {
            Some(_) => KeysError::WrongRootKey { module, version },
            None => KeysError::NoRootKey { module, version },
        }
    }

    /// Whether `condition` is true of a row of `table`: both are from code.
    pub(super) async fn finds(
        &self,
        table: &str,
        condition: &str,
        numbers: &[i32],
    ) -> Result<bool, KeysError> {
        // ast-grep-ignore: no-formatted-sql (names and conditions from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT EXISTS (SELECT 1 FROM {table} WHERE {condition})"
        ));
        let mut query = query.build_query_scalar();
        for number in numbers {
            query = query.bind(number);
        }
        query
            .fetch_one(self.0.database.across_tenants().writer())
            .await
            .map_err(|error| self.failed(error))
    }

    /// Looks for values that are not encrypted, which do not count while
    /// `APP_ENCRYPTION` is `on`: those that were written while it was `off`,
    /// or, where an encrypted column took the place of a readable one, by a
    /// release that knew of no other. An index finds them, so this takes no
    /// longer in a large table.
    async fn check_readable_values(&self) -> Result<(), KeysError> {
        for column in self.0.protected.encrypted {
            let EncryptedColumn { table, name, .. } = column;
            let condition = match column.replaces {
                Some(readable) => format!(
                    "{} AND ({name} IS NULL OR {NONE})",
                    readable.holds_a_value()
                ),
                None => format!("key_version <= 0 AND {name} IS NOT NULL"),
            };
            if self.finds(table, &condition, &[]).await? {
                return Err(KeysError::ReadableValues {
                    column: column.full_name(),
                });
            }
        }
        Ok(())
    }

    /// Looks for rows that are not signed, which do not count while
    /// `APP_ENCRYPTION` is `on`: those of a release that knew of no
    /// signature, or that were written while it was `off`. It takes no longer
    /// in a large table either.
    async fn check_unsigned_rows(&self) -> Result<(), KeysError> {
        for table in self.0.protected.signed {
            if self.finds(table.name, NONE, &[]).await? {
                return Err(KeysError::UnsignedRows { table: table.name });
            }
        }
        Ok(())
    }

    /// Looks for something on a list whose owner has no row to sign it, where
    /// the rows of a table hold their lists alone, and `keys rotate` makes
    /// those that are missing. While `APP_ENCRYPTION` is `on`, that does not
    /// count, and a query for the row finds nothing that would say so.
    ///
    /// It reads such a list once: a million rows take a third of a second.
    async fn check_lists_without_a_row(&self) -> Result<(), KeysError> {
        for table in self.0.protected.signed {
            for list in table.lists_alone() {
                let from = format!("{} AS list", list.table);
                if self.finds(&from, &list.has_no_owner(table), &[]).await? {
                    let (list, table) = (list.table, table.name);
                    return Err(KeysError::UnsignedList { list, table });
                }
            }
        }
        Ok(())
    }

    /// Looks for rows that nothing would find by their encrypted value: they
    /// were written before the column had a fingerprint. While `APP_ENCRYPTION`
    /// is `both` or `off`, those with a readable value are found by that. The
    /// index on the fingerprints has those that are null too, and the one on
    /// the versions says at once that there is nothing to look at where every
    /// row is readable.
    async fn check_fingerprints(&self) -> Result<(), KeysError> {
        for column in self.0.protected.encrypted {
            let (Some(fingerprint), Some(readable)) = (column.fingerprint, column.replaces) else {
                continue;
            };
            let EncryptedColumn { table, name, .. } = column;
            let mut condition = format!(
                "key_version > 0 AND {} IS NULL AND {name} IS NOT NULL",
                fingerprint.name
            );
            if self.mode() != EncryptionMode::On {
                condition.push_str(&format!(" AND NOT ({})", readable.holds_a_value()));
            }
            if self.finds(table, &condition, &[]).await? {
                return Err(KeysError::NoFingerprint {
                    column: column.full_name(),
                });
            }
        }
        Ok(())
    }

    /// Whether `column` is on the module's list: what changes the key goes
    /// over that list, and would miss it otherwise.
    pub(super) fn encrypts(&self, column: &EncryptedColumn) -> Result<(), KeysError> {
        if self.0.protected.encrypted.contains(column) {
            return Ok(());
        }
        Err(KeysError::NotListed {
            module: self.0.module,
            column: column.full_name(),
        })
    }

    /// Whether `table` is on the module's list.
    pub(super) fn lists(&self, table: &SignedTable) -> Result<(), KeysError> {
        self.0.protected.signs(self.0.module, table)
    }

    /// A table with rows that need a version which is not in `versions`: its
    /// `data_keys` was lost, or restored from another backup than the rows.
    async fn lost(&self, versions: &Versions) -> Result<Option<&'static str>, KeysError> {
        // The numbers that no version has: between two, and after the last.
        let mut gaps = Vec::new();
        let mut after = 0;
        for version in versions.found.keys() {
            if *version > after + 1 {
                gaps.push((after, *version));
            }
            after = *version;
        }
        for table in self.tables_that_need_it() {
            let mut lost = self.finds(table, "key_version > $1", &[after]).await?;
            for (low, high) in &gaps {
                let between = "key_version > $1 AND key_version < $2";
                lost = lost || self.finds(table, between, &[*low, *high]).await?;
            }
            if lost {
                return Ok(Some(table));
            }
        }
        Ok(None)
    }

    /// Makes a version with this number, unless there is one, and records it
    /// in the module's table of changes. Returns whether it did.
    pub(super) async fn make(&self, version: i32) -> Result<bool, KeysError> {
        let module = self.0.module;
        let Some(root) = &self.0.encryption.root else {
            return Err(KeysError::NoRootKey { module, version });
        };
        let locked = root.lock(module, version, Standing::Live, &DataSecret::random());
        let change = Change {
            id: Uuid::now_v7(),
            at: SystemClock.now(),
            by: Author::System,
            action: self.make_key(),
            resource: kernel::urn(module, "key", version),
            related: None,
            principal: None,
        };
        // The key is the deployment's, one for all its tenants.
        let own = self.0.database.of_the_deployment();
        let mut tx = self.begin_on(&own, BEGIN_MAKE).await?;
        // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
        let mut insert = QueryBuilder::<Postgres>::new(format!(
            "INSERT INTO {module}.data_keys (id, version, locked_key, created_at) \
             VALUES ($1, $2, $3, now()) \
             ON CONFLICT (version) DO NOTHING"
        ));
        let made = insert
            .build()
            .bind(Uuid::now_v7())
            .bind(version)
            .bind(locked)
            .execute(&mut *tx)
            .await
            .map_err(|error| self.failed(error))?;
        if made.rows_affected() == 0 {
            return Ok(false);
        }
        record_change_in(&mut tx, &self.changes(), &change)
            .await
            .map_err(|error| self.failed(error))?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        change.trace();
        tracing::info!(module, version, "made a new version of the module's key");
        Ok(true)
    }

    /// Begins a transaction on the writer that goes over the rows of every
    /// tenant, with the limits that `begin` sets.
    pub(super) async fn begin(
        &self,
        begin: &'static str,
    ) -> Result<Transaction<'static, Postgres>, KeysError> {
        self.begin_on(&self.0.database.across_tenants(), begin)
            .await
    }

    /// As [`begin`](Self::begin), for one that changes a version, or writes
    /// rows anew.
    pub(super) async fn begin_change(&self) -> Result<Transaction<'static, Postgres>, KeysError> {
        self.begin(if self.0.database.has_tenants() {
            BEGIN_CHANGE_ACROSS_TENANTS
        } else {
            BEGIN_CHANGE
        })
        .await
    }

    async fn begin_on(
        &self,
        database: &Database,
        begin: &'static str,
    ) -> Result<Transaction<'static, Postgres>, KeysError> {
        database
            .writer()
            .begin_with(begin)
            .await
            .map_err(|error| self.failed(error))
    }

    /// What encrypts the values of a row that is about to be written. Ask
    /// for it before the transaction that writes the row begins: it may take
    /// a connection of its own from the pool. Ask again for each transaction:
    /// it stops working after half an hour, since the key may have been
    /// changed by then.
    ///
    /// Fails while the settings lack the root key of a newer version than
    /// those that open: what an older one writes may soon no longer count.
    pub async fn to_write(&self) -> Result<Sealer, AppError> {
        let versions = match self.mode() {
            EncryptionMode::Off => self.at_hand(),
            EncryptionMode::On | EncryptionMode::Both => self.recent(None).await?,
        };
        Ok(self.sealer(&versions)?)
    }

    /// Reads the versions again if that was more than a minute ago, whatever
    /// `APP_ENCRYPTION` is, and fails where [`to_write`](Self::to_write)
    /// would. A look-up that must not tell whether it found anything, as of
    /// the password that goes with an address, asks for this first: then it
    /// takes as many statements, and fails as often, for what is there as for
    /// what is not.
    pub async fn up_to_date(&self) -> Result<(), AppError> {
        let versions = self.recent(None).await?;
        self.sealer(&versions)?;
        Ok(())
    }

    /// The newest of `versions`, to encrypt and sign with.
    ///
    /// Fails while one that is newer, and counts, does not open, as where
    /// this process was not told of a new root key. The others write with that
    /// one, and retire the versions before: what this one wrote with them
    /// would be lost then. Reading what opens goes on.
    pub(super) fn to_seal_with<'v>(
        &self,
        versions: &'v Versions,
    ) -> Result<(i32, &'v Arc<DataKey>), KeysError> {
        let module = self.0.module;
        let newest = versions.newest();
        let after = newest.map_or(0, |(version, _)| version);
        let mut newer = versions.found.iter().rev();
        let newer = newer.find(|(_, found)| matches!(found, Version::Locked { retired: false }));
        match newer {
            Some((version, _)) if *version > after => {
                let version = *version;
                Err(KeysError::NewerVersionLocked { module, version })
            }
            _ => newest.ok_or(KeysError::NoVersion { module }),
        }
    }

    /// What encrypts and signs with the newest of `versions`; or, while
    /// `APP_ENCRYPTION` is `off`, with none.
    pub(super) fn sealer(&self, versions: &Versions) -> Result<Sealer, KeysError> {
        let key = match self.mode() {
            EncryptionMode::Off => None,
            EncryptionMode::On | EncryptionMode::Both => {
                let (version, key) = self.to_seal_with(versions)?;
                Some((version, Arc::clone(key)))
            }
        };
        Ok(Sealer {
            keys: self.clone(),
            key,
            read_at: versions.read_at,
            signs_nothing: false,
        })
    }

    /// What opens the values of rows that were read, whose `key_version` is
    /// one of `versions`. While only encrypted values count, it fails when
    /// the settings lack the root key that one of them is locked with, which
    /// says nothing of the values. Not for one that is called retired: what
    /// it encrypted or signed does not count, with that root key or without.
    pub async fn to_read(
        &self,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
    ) -> Result<Opener, AppError> {
        self.opener(versions, None).await
    }

    /// As [`to_read`](Self::to_read), within the transaction of `conn`: it
    /// takes no other connection, which every transaction that holds one
    /// could be waiting for.
    pub async fn to_read_on(
        &self,
        conn: &mut PgConnection,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
    ) -> Result<Opener, AppError> {
        self.opener(versions, Some(conn)).await
    }

    async fn opener(
        &self,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
        on: Option<&mut PgConnection>,
    ) -> Result<Opener, AppError> {
        let needed = needed(versions);
        let versions = self.with(&needed, on).await?;
        // Then the value may well be right, and an instance with the right
        // settings opens it. In the other modes, the row counts without a
        // signature, and may hold the value readable too, which needs no key.
        if self.0.encryption.mode() == EncryptionMode::On {
            for version in needed {
                let found = versions.found.get(&version);
                if matches!(found, Some(Version::Locked { retired: false })) {
                    return Err(self.locked(version).into());
                }
            }
        }
        Ok(self.opener_of(&versions))
    }

    /// What opens the values that `versions` encrypted, and counts those that
    /// do not count.
    pub(super) fn opener_of(&self, versions: &Arc<Versions>) -> Opener {
        Opener {
            module: self.0.module,
            protected: self.0.protected,
            mode: self.mode(),
            versions: Arc::clone(versions),
            refused: Some(self.0.refused.clone()),
            retired_count: false,
        }
    }

    /// As [`to_read_on`](Self::to_read_on), for who goes over the rows: a
    /// value whose version no root key opens does not count, as if there were
    /// none, and stops nobody. What does not count is not counted either: the
    /// same row would be, time and again.
    ///
    /// With it comes what writes the same rows anew: with the newest version
    /// of those that it knows, theirs among them. So it takes no row back
    /// from one that another command has made meanwhile.
    pub(super) async fn to_renew_on(
        &self,
        conn: &mut PgConnection,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
    ) -> Result<(Opener, Sealer), KeysError> {
        let versions = self.with(&needed(versions), Some(conn)).await?;
        let sealer = self.sealer(&versions)?;
        let opener = Opener {
            module: self.0.module,
            protected: self.0.protected,
            mode: self.mode(),
            versions,
            refused: None,
            retired_count: false,
        };
        Ok((opener, sealer))
    }

    /// As [`to_renew_on`](Self::to_renew_on), for who changes nothing: only
    /// what is encrypted or signed counts, whatever `APP_ENCRYPTION` is.
    pub(super) async fn to_check_on(
        &self,
        conn: &mut PgConnection,
        versions: impl IntoIterator<Item: Into<Option<i32>>>,
    ) -> Result<Opener, KeysError> {
        Ok(Opener {
            module: self.0.module,
            protected: self.0.protected,
            mode: EncryptionMode::On,
            versions: self.with(&needed(versions), Some(conn)).await?,
            refused: None,
            retired_count: false,
        })
    }

    /// The versions at hand, read again if one of `needed` is not among them.
    pub(super) async fn with(
        &self,
        needed: &BTreeSet<i32>,
        mut on: Option<&mut PgConnection>,
    ) -> Result<Arc<Versions>, KeysError> {
        if needed.is_empty() {
            return Ok(self.at_hand());
        }
        let at_hand = self.recent(on.as_deref_mut()).await?;
        // Another instance has just made it, or somebody made it up.
        if needed
            .iter()
            .any(|version| !at_hand.found.contains_key(version))
        {
            return self.read_since(Instant::now(), on).await;
        }
        Ok(at_hand)
    }

    fn at_hand(&self) -> Arc<Versions> {
        let at_hand = self
            .0
            .at_hand
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(&at_hand)
    }

    /// The versions as they were at most a minute ago; or, when they cannot
    /// be read, at most ten.
    pub(super) async fn recent(
        &self,
        on: Option<&mut PgConnection>,
    ) -> Result<Arc<Versions>, KeysError> {
        let at_hand = self.at_hand();
        let age = at_hand.read_at.elapsed();
        if age < RECENT {
            return Ok(at_hand);
        }
        // Another task reads them for all, or has just done so in vain, and
        // nobody has to wait for it.
        let in_vain = |(at, _): &(Instant, KeysError)| at.elapsed() < NOT_ASKED_AGAIN_FOR;
        let not_now = match self.0.reading.try_lock() {
            Ok(last) => last.as_ref().is_some_and(in_vain),
            Err(_) => true,
        };
        if age < USABLE && not_now {
            return Ok(at_hand);
        }
        let in_a_transaction = on.is_some();
        match self.read_since(at_hand.read_at, on).await {
            // A failed statement has ended the caller's transaction.
            Err(error) if !in_a_transaction && at_hand.read_at.elapsed() < USABLE => {
                tracing::warn!(
                    module = self.0.module,
                    error = %error_chain(&error),
                    "could not read the versions of the module's key again; going on with those \
                     at hand"
                );
                Ok(at_hand)
            }
            read => read,
        }
    }

    /// The versions, by a read that began after `moment`: another task's,
    /// if one has made it meanwhile.
    pub(super) async fn read_since(
        &self,
        moment: Instant,
        on: Option<&mut PgConnection>,
    ) -> Result<Arc<Versions>, KeysError> {
        let read = match on {
            // Without waiting for another task, whose read may wait for the
            // connection that this one holds.
            Some(conn) => self.read(conn).await?,
            None => {
                let asked = Instant::now();
                let mut reading = self.0.reading.lock().await;
                let at_hand = self.at_hand();
                if at_hand.read_at > moment {
                    return Ok(at_hand);
                }
                // The database has just failed the task that this one waited
                // for. Else each of those in line would wait for it in turn.
                if let Some((_, error)) = reading.as_ref().filter(|(at, _)| *at > asked) {
                    return Err(error.clone());
                }
                let module = self.0.module;
                let read = tokio::time::timeout(READ_WITHIN, self.read_through_the_pool())
                    .await
                    .unwrap_or(Err(KeysError::NoAnswer { module }));
                *reading = read
                    .as_ref()
                    .err()
                    .map(|error| (Instant::now(), error.clone()));
                read?
            }
        };
        let read = Arc::new(read);
        let mut at_hand = self
            .0
            .at_hand
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if at_hand.read_at <= read.read_at {
            *at_hand = Arc::clone(&read);
        }
        Ok(read)
    }

    async fn read_through_the_pool(&self) -> Result<Versions, KeysError> {
        let own = self.0.database.of_the_deployment();
        let mut tx = self.begin_on(&own, BEGIN_READ).await?;
        let read = self.read(&mut tx).await?;
        tx.commit().await.map_err(|error| self.failed(error))?;
        Ok(read)
    }

    /// The versions that `data_keys` holds now.
    async fn read(&self, conn: &mut PgConnection) -> Result<Versions, KeysError> {
        let module = self.0.module;
        let read_at = Instant::now();
        // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
        let mut query = QueryBuilder::<Postgres>::new(format!(
            "SELECT version, locked_key, retired_at IS NOT NULL FROM {module}.data_keys"
        ));
        let rows: Vec<(i32, Vec<u8>, bool)> = query
            .build_query_as()
            .fetch_all(conn)
            .await
            .map_err(|error| self.failed(error))?;
        let root = self.0.encryption.root.as_deref();
        let found = rows
            .into_iter()
            .map(|(number, locked, retired)| {
                let opened = root.and_then(|root| root.unlock(module, number, &locked));
                let version = match opened {
                    Some((standing, key)) => Version::Open(standing, key),
                    None => Version::Locked { retired },
                };
                (number, version)
            })
            .collect();
        Ok(Versions { read_at, found })
    }

    /// Goes on only while the module's tables are as this program knows them,
    /// where it was told which migrations it has
    /// ([`with_migrations`](Self::with_migrations)).
    ///
    /// For what writes rows anew, in the transaction that holds the lock of
    /// each: a migration that adds a column to their table waits for it, and
    /// so does whoever writes to them, so that what this finds holds until
    /// the transaction ends.
    pub(super) async fn check_history(&self, conn: &mut PgConnection) -> Result<(), KeysError> {
        let module = self.0.module;
        let Some(migrations) = self.0.migrations.get() else {
            return Ok(());
        };
        let known: Vec<i64> = migrations.iter().map(|known| known.version).collect();
        // ast-grep-ignore: no-formatted-sql (`module` is a name from code)
        let mut newer = QueryBuilder::<Postgres>::new(format!(
            "SELECT EXISTS (SELECT 1 FROM {module}._sqlx_migrations WHERE version <> ALL($1))"
        ));
        let newer = newer.build_query_scalar().bind(known).fetch_one(conn).await;
        match newer {
            Ok(false) => Ok(()),
            Ok(true) => Err(KeysError::NewerTables { module }),
            Err(error) if code_of(&error).as_deref() == Some("42501") => {
                Err(KeysError::HistoryRefused { module })
            }
            Err(error) => Err(self.failed(error)),
        }
    }

    pub(super) fn failed(&self, source: sqlx::Error) -> KeysError {
        let module = self.0.module;
        let code = code_of(&source);
        // undefined_table, or invalid_schema_name.
        if matches!(code.as_deref(), Some("42P01" | "3F000")) {
            KeysError::NoTable { module }
        } else {
            let source = Arc::new(source);
            KeysError::Database { module, source }
        }
    }
}

/// Postgres's code for `error`, if it comes from there.
fn code_of(error: &sqlx::Error) -> Option<Cow<'_, str>> {
    error.as_database_error().and_then(|error| error.code())
}

/// The versions of the module's key that rows need. Without one, or with 0,
/// a row's values are not encrypted.
pub(super) fn needed(versions: impl IntoIterator<Item: Into<Option<i32>>>) -> BTreeSet<i32> {
    versions
        .into_iter()
        .filter_map(Into::into)
        .filter(|version| *version > 0)
        .collect()
}

/// An error and what caused it, on one line.
pub(super) fn error_chain(error: &dyn std::error::Error) -> String {
    let mut chain = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        chain.push_str(": ");
        chain.push_str(&cause.to_string());
        source = cause.source();
    }
    chain
}

/// What another column of a value's row holds, by its name: `None` for a
/// null. The bytes are those that Postgres sends for it: a text's, or the 16
/// of a UUID. Where an encrypted column takes its place, it is what
/// [`RowOpener::open_in_place`] gives for the two; and where that is `None`,
/// an empty text if the column may not be null.
pub type Tie<'v> = (&'static str, Option<&'v [u8]>);

/// The place of a value of `column` in the row `row`, whose `ties` hold what
/// the column is tied to. Fails with the name of one that is not among them.
fn place(column: &EncryptedColumn, row: Uuid, ties: &[Tie<'_>]) -> Result<Place, &'static str> {
    let mut parts = vec![
        b"value".as_slice(),
        column.table.as_bytes(),
        column.name.as_bytes(),
        row.as_bytes(),
    ];
    for tie in column.ties {
        let (_, value) = ties.iter().find(|(name, _)| name == tie).ok_or(*tie)?;
        if names_no_tenant(tie, *value) {
            continue;
        }
        parts.push(tie.as_bytes());
        // So that a null is no empty text.
        parts.push(if value.is_some() { b"value" } else { b"null" });
        parts.push(value.unwrap_or_default());
    }
    Ok(Place::new(&parts))
}

/// Encrypts the values of the rows that are about to be written, and signs
/// the rows, with the newest version of the module's key.
#[derive(Clone)]
pub struct Sealer {
    pub(super) keys: ModuleKeys,
    /// `None` while `APP_ENCRYPTION` is `off`.
    pub(super) key: Option<(i32, Arc<DataKey>)>,
    /// When the read of the versions began that `key` is the newest of.
    pub(super) read_at: Instant,
    /// Whether it leaves each row that it is to sign without a signature.
    pub(super) signs_nothing: bool,
}

impl Sealer {
    /// The version and its key, unless it may have been replaced and retired
    /// by the time that the rows are saved.
    pub(super) fn key(&self) -> Result<Option<&(i32, Arc<DataKey>)>, KeysError> {
        if self.key.is_some() && self.read_at.elapsed() > SEALS_FOR {
            let module = self.keys.0.module;
            return Err(KeysError::OldSealer { module });
        }
        Ok(self.key.as_ref())
    }

    /// What a row's `key_version` takes: 0 says that nothing in it is
    /// encrypted or signed.
    pub(super) fn version(&self) -> i32 {
        self.key.as_ref().map_or(0, |(version, _)| *version)
    }

    /// For the values of the row with this id. For one with a unique value
    /// ([`EncryptedColumn::unique_by`]), take [`Claimed::row`].
    pub fn row(&self, id: Uuid) -> RowSealer<'_> {
        RowSealer {
            sealer: self,
            id,
            ties: &[],
            unique: Unique::Refused,
        }
    }

    /// As [`row`](Self::row), which may take the unique value `claimed`.
    pub(super) fn claimed_row<'s>(&'s self, id: Uuid, claimed: &'s Claimed) -> RowSealer<'s> {
        RowSealer {
            unique: Unique::Claimed(claimed),
            ..self.row(id)
        }
    }

    /// As [`row`](Self::row), for a row that keeps its values: it is unique
    /// as it was.
    pub(crate) fn row_anew(&self, id: Uuid) -> RowSealer<'_> {
        RowSealer {
            unique: Unique::AsItWas,
            ..self.row(id)
        }
    }
}

/// Encrypts the values of one row. Write all of them together, with
/// [`version`](Self::version): a row has one version for all its columns.
#[derive(Clone, Copy)]
pub struct RowSealer<'s> {
    sealer: &'s Sealer,
    id: Uuid,
    ties: &'s [Tie<'s>],
    unique: Unique<'s>,
}

/// Which value a row may take in a unique column.
#[derive(Clone, Copy)]
enum Unique<'s> {
    /// None: another row may have it.
    Refused,
    /// The one that was claimed for it.
    Claimed(&'s Claimed),
    /// The one that it has.
    AsItWas,
}

/// What a readable column and the encrypted one that takes its place
/// ([`EncryptedColumn::in_place_of`]) hold for one value. Write all of it.
#[derive(Clone, PartialEq, Eq)]
pub struct InPlace<'v> {
    /// The value; or, while `APP_ENCRYPTION` is `on`, what the column holds
    /// that has none: a null, or an empty text where it may not be null.
    pub readable: Option<&'v str>,
    /// The value encrypted. `None` while `APP_ENCRYPTION` is `off`.
    pub sealed: Option<Vec<u8>>,
    /// What the column holds that the row is found by
    /// ([`EncryptedColumn::found_by`]). `None` where there is none, and while
    /// `APP_ENCRYPTION` is `off`.
    pub fingerprint: Option<Vec<u8>>,
    /// What the column holds that says which of the two do
    /// ([`EncryptedColumn::marked`]), where there is one.
    pub mark: Option<&'static str>,
}

/// Shows no value.
impl fmt::Debug for InPlace<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InPlace").finish_non_exhaustive()
    }
}

impl<'s> RowSealer<'s> {
    /// With what the row's other columns hold that a value is tied to
    /// ([`EncryptedColumn::tied_to`]).
    pub fn tied_to(self, ties: &'s [Tie<'s>]) -> Self {
        Self { ties, ..self }
    }

    /// What the row's `key_version` takes: 0 says that its values are
    /// readable.
    pub fn version(&self) -> i32 {
        self.sealer.version()
    }

    /// What `column` takes for `value`: the value encrypted, or, while
    /// `APP_ENCRYPTION` is `off`, as it is.
    pub fn seal(&self, column: &EncryptedColumn, value: &[u8]) -> Result<Vec<u8>, AppError> {
        if column.replaces.is_some() {
            return Err(KeysError::InPlace {
                column: column.full_name(),
            }
            .into());
        }
        let sealed = self.encrypt(column, value)?;
        Ok(sealed.unwrap_or_else(|| value.to_vec()))
    }

    /// What `column` and the readable one that it takes the place of
    /// ([`EncryptedColumn::in_place_of`]) hold for `value`.
    pub fn seal_in_place<'v>(
        &self,
        column: &EncryptedColumn,
        value: &'v str,
    ) -> Result<InPlace<'v>, AppError> {
        let Some(replaced) = column.replaces else {
            return Err(KeysError::NotInPlace {
                column: column.full_name(),
            }
            .into());
        };
        // Else the way back would end at its row.
        if value.contains('\0') {
            return Err(KeysError::HoldsNul {
                column: column.full_name(),
            }
            .into());
        }
        let sealed = self.encrypt(column, value.as_bytes())?;
        let fingerprint = self.fingerprint(column, value)?;
        let mode = self.sealer.keys.0.encryption.mode();
        let readable = match mode {
            EncryptionMode::On => replaced.emptied(),
            EncryptionMode::Both | EncryptionMode::Off => Some(value),
        };
        Ok(InPlace {
            readable,
            sealed,
            fingerprint,
            mark: column.mark.map(|mark| mark.of(mode)),
        })
    }

    /// The fingerprint of `value`, where `column` has one and
    /// `APP_ENCRYPTION` is not `off`.
    fn fingerprint(
        &self,
        column: &EncryptedColumn,
        value: &str,
    ) -> Result<Option<Vec<u8>>, KeysError> {
        let Some(fingerprint) = column.fingerprint else {
            return Ok(None);
        };
        let may_take_it = match self.unique {
            Unique::Refused => !fingerprint.unique,
            Unique::Claimed(claimed) => !fingerprint.unique || claimed.covers(column, value),
            Unique::AsItWas => true,
        };
        if !may_take_it {
            return Err(KeysError::NotClaimed {
                column: column.full_name(),
            });
        }
        let key = self.sealer.key()?;
        Ok(key.map(|(_, key)| fingerprint.of(key, column, value)))
    }

    /// `value` encrypted. `None` while `APP_ENCRYPTION` is `off`.
    fn encrypt(
        &self,
        column: &EncryptedColumn,
        value: &[u8],
    ) -> Result<Option<Vec<u8>>, KeysError> {
        self.sealer.keys.encrypts(column)?;
        let place = place(column, self.id, self.ties).map_err(|tie| KeysError::NotTied {
            column: column.full_name(),
            tie,
        })?;
        let key = self.sealer.key()?;
        Ok(key.map(|(_, key)| key.values.seal(&place, value)))
    }
}

/// Opens the values of rows that were read, and checks the signatures of
/// others.
///
/// That one opens, or checks out, says that the module wrote it, for the row
/// that it is in. It does not say that this row is the one that the query
/// looked for: whoever can change more of the database than its rows can have
/// it give another. So where something goes by which row it is, compare what
/// you asked for with what the row holds: its id, or a column that the value is
/// [tied to](EncryptedColumn::tied_to).
#[derive(Clone)]
pub struct Opener {
    module: &'static str,
    protected: Protected,
    pub(super) mode: EncryptionMode,
    pub(super) versions: Arc<Versions>,
    /// `None` for who goes over the rows again and again.
    refused: Option<Counter<u64>>,
    /// Whether what a retired version encrypted counts, though only encrypted
    /// values do.
    retired_count: bool,
}

impl Opener {
    /// Whether `table` is on the module's list.
    pub(super) fn lists(&self, table: &SignedTable) -> Result<(), KeysError> {
        self.protected.signs(self.module, table)
    }

    /// The same, for values that nobody encrypts anew when the key changes,
    /// such as those of a message that waits in a broker: what a version
    /// encrypted that is retired since counts too. In a table it would not,
    /// where every row has been written anew by then.
    #[must_use]
    pub fn with_retired(self) -> Self {
        Self {
            retired_count: true,
            ..self
        }
    }

    /// The same versions, while `APP_ENCRYPTION` is `mode`.
    pub(super) fn in_mode(&self, mode: EncryptionMode) -> Self {
        Self {
            mode,
            ..self.clone()
        }
    }

    /// Counts something from `table` that does not count.
    pub(super) fn refused(&self, table: &'static str, reason: &'static str) {
        let counted = [
            KeyValue::new("db.collection.name", table),
            KeyValue::new("reason", reason),
        ];
        if let Some(refused) = &self.refused {
            refused.add(1, &counted);
        }
    }

    /// For the values of the row with this id, whose `key_version` is
    /// `version`.
    pub fn row(&self, id: Uuid, version: impl Into<Option<i32>>) -> RowOpener<'_> {
        RowOpener {
            opener: self,
            id,
            version: version.into().filter(|version| *version > 0),
            ties: &[],
        }
    }
}

/// Opens the values of one row.
#[derive(Clone, Copy)]
pub struct RowOpener<'o> {
    opener: &'o Opener,
    id: Uuid,
    /// Which version encrypted the row's values. `None` where they are
    /// readable.
    version: Option<i32>,
    ties: &'o [Tie<'o>],
}

impl<'o> RowOpener<'o> {
    /// With what the row's other columns hold that a value is tied to
    /// ([`EncryptedColumn::tied_to`]).
    pub fn tied_to(self, ties: &'o [Tie<'o>]) -> Self {
        Self { ties, ..self }
    }

    /// The value of `column`, which holds `sealed`.
    pub fn open(&self, column: &EncryptedColumn, sealed: &[u8]) -> Result<Vec<u8>, Unopened> {
        let Some(version) = self.version else {
            // Where a column takes a readable one's place, what is readable
            // is in that one, and never here.
            return if column.replaces.is_some() {
                Err(self.unopened(column, Why::NoVersion))
            } else if self.only_encrypted_values_count() {
                Err(self.unopened(column, Why::Readable))
            } else {
                Ok(sealed.to_vec())
            };
        };
        let key = match self.opener.versions.found.get(&version) {
            Some(Version::Open(Standing::Retired, _))
                if self.only_encrypted_values_count() && !self.opener.retired_count =>
            {
                return Err(self.unopened(column, Why::RetiredVersion(version)));
            }
            Some(Version::Open(_, key)) => key,
            Some(Version::Locked { retired }) => {
                let why = if *retired && self.only_encrypted_values_count() {
                    Why::GivenUpVersion(version)
                } else {
                    Why::LockedVersion(version)
                };
                return Err(self.unopened(column, why));
            }
            None => return Err(self.unopened(column, Why::NoSuchVersion(version))),
        };
        let place = place(column, self.id, self.ties)
            .map_err(|tie| self.unopened(column, Why::NotTied(tie)))?;
        key.values
            .open(&place, sealed)
            .ok_or_else(|| self.unopened(column, Why::Changed(version)))
    }

    /// As [`open`](Self::open), for a text.
    pub fn open_text(&self, column: &EncryptedColumn, sealed: &[u8]) -> Result<String, Unopened> {
        String::from_utf8(self.open(column, sealed)?)
            .map_err(|_| self.unopened(column, Why::NoText))
    }

    /// The text of `column`, which took the place of a readable one
    /// ([`EncryptedColumn::in_place_of`]) that holds `readable`. `None`
    /// where neither holds any.
    ///
    /// - While `APP_ENCRYPTION` is `on`, the encrypted one counts alone.
    /// - While it is `both`, either does: an instance that knows of no
    ///   encryption writes the readable one alone, and one with `on` the
    ///   other. Where a row has both, they have to be the same text. No
    ///   instance leaves two that differ
    ///   ([what sees to that](EncryptedColumn::in_place_of)), and nothing
    ///   says which of them somebody else wrote.
    /// - While it is `off`, the readable one counts, if there is one.
    pub fn open_in_place(
        &self,
        column: &EncryptedColumn,
        sealed: Option<&[u8]>,
        readable: Option<&str>,
    ) -> Result<Option<String>, Unopened> {
        let mode = self.opener.mode;
        let value = column.replaces.and_then(|found| found.value(readable));
        let Some(sealed) = sealed else {
            return match (mode, value) {
                (EncryptionMode::On, Some(_)) => Err(self.unopened(column, Why::Readable)),
                (_, Some(value)) => Ok(Some(value.to_owned())),
                // Empty, it is what is left there while encryption is on. In
                // a row that nothing encrypted, it is the text.
                (EncryptionMode::Both | EncryptionMode::Off, None) if self.version.is_none() => {
                    Ok(readable.map(str::to_owned))
                }
                (_, None) => Ok(None),
            };
        };
        if let (EncryptionMode::Off, Some(value)) = (mode, value) {
            return Ok(Some(value.to_owned()));
        }
        let text = self.open_text(column, sealed)?;
        if mode == EncryptionMode::Both && value.is_some_and(|value| value != text) {
            return Err(self.unopened(column, Why::Differs));
        }
        Ok(Some(text))
    }

    /// The fingerprint that belongs beside `value`, which `column` holds
    /// encrypted with the row's version. `None` where the column has none.
    pub(super) fn fingerprint(&self, column: &EncryptedColumn, value: &[u8]) -> Option<Vec<u8>> {
        let fingerprint = column.fingerprint?;
        match self.opener.versions.found.get(&self.version?)? {
            Version::Open(_, key) => Some(fingerprint.of(key, column, str::from_utf8(value).ok()?)),
            Version::Locked { .. } => None,
        }
    }

    /// Refuses a row that names a version which the module's `data_keys` does
    /// not hold, whether or not one of its values, such as that of `column`,
    /// needs it.
    pub(super) fn names_no_lost_version(&self, column: &EncryptedColumn) -> Result<(), Unopened> {
        match self.version {
            Some(version) if !self.opener.versions.found.contains_key(&version) => {
                Err(self.unopened(column, Why::NoSuchVersion(version)))
            }
            _ => Ok(()),
        }
    }

    fn only_encrypted_values_count(&self) -> bool {
        self.opener.mode == EncryptionMode::On
    }

    pub(super) fn unopened(&self, column: &EncryptedColumn, why: Why) -> Unopened {
        if let Some(reason) = why.name() {
            self.opener.refused(column.table, reason);
        }
        Unopened {
            table: column.table,
            column: column.name,
            row: self.id,
            why,
        }
    }
}

/// For the tests of what encrypts with a module's key and has no database,
/// such as a queue on a broker ([`crate::testing`]).
#[cfg(any(test, feature = "testing"))]
impl ModuleKeys {
    /// With one more version of the key than it has at hand, which no
    /// database holds, and each before it retired. They serve for ten
    /// minutes, as where the database is away.
    pub(crate) fn changed_in_memory(&self) -> Self {
        let Inner {
            module, encryption, ..
        } = &*self.0;
        let at_hand = self.at_hand();
        let earlier = at_hand.found.iter().map(|(number, version)| match version {
            Version::Open(_, key) => (*number, Version::Open(Standing::Retired, Arc::clone(key))),
            Version::Locked { .. } => (*number, Version::Locked { retired: true }),
        });
        let mut found: BTreeMap<i32, Version> = earlier.collect();
        let root = encryption.root.as_deref().expect("a root key for tests");
        let number = at_hand.next_number().expect("a number is left");
        let locked = root.lock(module, number, Standing::Live, &DataSecret::random());
        let opened = root.unlock(module, number, &locked);
        let (standing, key) = opened.expect("what it has just locked");
        found.insert(number, Version::Open(standing, key));
        self.holding(encryption, found)
    }

    /// The same versions, each locked with a root key that the settings lack:
    /// those of an instance that was left out when the root key was changed.
    pub(crate) fn locked_in_memory(&self) -> Self {
        let at_hand = self.at_hand();
        let found = at_hand.found.iter().map(|(number, version)| {
            let retired = match version {
                Version::Open(standing, _) => *standing == Standing::Retired,
                Version::Locked { retired } => *retired,
            };
            (*number, Version::Locked { retired })
        });
        self.holding(&self.0.encryption, found.collect())
    }

    /// The same versions, with `APP_ENCRYPTION` set to `mode`: another
    /// instance's.
    pub(crate) fn in_mode(&self, mode: EncryptionMode) -> Self {
        let at_hand = self.at_hand();
        let found = at_hand.found.iter().map(|(number, version)| match version {
            Version::Open(standing, key) => (*number, Version::Open(*standing, Arc::clone(key))),
            Version::Locked { retired } => (*number, Version::Locked { retired: *retired }),
        });
        let encryption = self.0.encryption.clone().with_mode(mode);
        self.holding(&encryption, found.collect())
    }

    fn holding(&self, encryption: &Encryption, found: BTreeMap<i32, Version>) -> Self {
        let Inner {
            module,
            database,
            protected,
            ..
        } = &*self.0;
        let other = Self::unread(module, database.clone(), *protected, encryption);
        let read_at = Instant::now();
        *other.0.at_hand.write().expect("nothing has failed there") =
            Arc::new(Versions { read_at, found });
        other
    }
}

#[cfg(test)]
pub(super) mod tests {
    use opentelemetry::metrics::MeterProvider as _;
    use opentelemetry_sdk::metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData},
    };

    use super::*;
    use crate::{crypto::cipher::RootKeys, testing::unread_module_keys};

    const NAME: EncryptedColumn = EncryptedColumn::new("things.things", "name");
    const NOTE: EncryptedColumn =
        EncryptedColumn::new("things.things", "encrypted_note").in_place_of("note");
    const NICK: EncryptedColumn =
        EncryptedColumn::new("things.things", "encrypted_nick").in_place_of_nullable("nick");
    const LINK: EncryptedColumn =
        EncryptedColumn::new("things.things", "link").tied_to(&["address", "owner_id"]);
    const LISTED: &[EncryptedColumn] = &[NAME, NOTE, NICK, LINK];

    const MODES: [EncryptionMode; 3] = [
        EncryptionMode::On,
        EncryptionMode::Both,
        EncryptionMode::Off,
    ];

    /// The table of a module's keys, as its migrations make it.
    pub const DATA_KEYS: &str = "CREATE TABLE things.data_keys (id UUID PRIMARY KEY, \
             version INTEGER NOT NULL UNIQUE CHECK (version > 0), \
             locked_key BYTEA NOT NULL, created_at TIMESTAMPTZ NOT NULL, \
             unused_since TIMESTAMPTZ, retired_at TIMESTAMPTZ)";

    /// And that of its changes.
    pub const CHANGES: &str = "CREATE TABLE things.changes (id UUID PRIMARY KEY, \
             changed_at TIMESTAMPTZ NOT NULL, actor_kind TEXT NOT NULL, actor_id UUID, \
             action TEXT NOT NULL, resource TEXT NOT NULL, related TEXT, principal_id UUID)";

    pub fn opener(mode: EncryptionMode, found: impl IntoIterator<Item = (i32, Version)>) -> Opener {
        counted_opener(mode, found, &global::meter("test"))
    }

    /// As [`opener`], which counts with `meter` what it refuses.
    pub fn counted_opener(
        mode: EncryptionMode,
        found: impl IntoIterator<Item = (i32, Version)>,
        meter: &Meter,
    ) -> Opener {
        Opener {
            module: "things",
            protected: Protected::default(),
            mode,
            versions: Arc::new(Versions {
                read_at: Instant::now(),
                found: found.into_iter().collect(),
            }),
            refused: Some(refused(meter)),
            retired_count: false,
        }
    }

    /// What `run` counts as refused with the meter that it gets, by table and
    /// reason.
    pub fn counted(run: impl FnOnce(&Meter)) -> Vec<(String, u64)> {
        let exporter = InMemoryMetricExporter::default();
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter.clone())
            .build();
        run(&provider.meter("test"));
        provider.force_flush().expect("flushed");

        let mut counts = Vec::new();
        for resource in exporter.get_finished_metrics().expect("the metrics") {
            for metric in resource.scope_metrics().flat_map(|scope| scope.metrics()) {
                assert_eq!(metric.name(), "crypto.refused");
                let AggregatedMetrics::U64(MetricData::Sum(sum)) = metric.data() else {
                    panic!("not a sum: {metric:?}");
                };
                for point in sum.data_points() {
                    let mut attributes: Vec<_> =
                        point.attributes().map(|kv| kv.value.to_string()).collect();
                    attributes.sort();
                    counts.push((attributes.join(" "), point.value()));
                }
            }
        }
        counts.sort();
        counts
    }

    /// A version that `root` locked and opened again.
    pub fn version(root: &RootKeys, number: i32, standing: Standing) -> Version {
        let locked = root.lock("things", number, standing, &DataSecret::random());
        let (found, key) = root.unlock("things", number, &locked).expect("it opens");
        Version::Open(found, key)
    }

    fn sealed(version: &Version, column: &EncryptedColumn, row: Uuid, value: &str) -> Vec<u8> {
        let Version::Open(_, key) = version else {
            panic!("it is open");
        };
        let place = place(column, row, &[]).expect("tied to nothing");
        key.values.seal(&place, value.as_bytes())
    }

    fn why<T>(opened: Result<T, Unopened>) -> Option<Why> {
        opened.err().map(|unopened| unopened.why)
    }

    /// A start stops on each of these, and whoever reads why may have the
    /// server's image and nothing else (ADR 0236).
    #[test]
    fn what_stops_a_start_says_where_to_read_what_to_do() {
        let steps = kernel::document!(
            "docs/guides/encrypt-sensitive-data.md#2-bring-a-database-that-was-used-without-encryption"
        );
        let start_again =
            kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection");
        let (list, table) = ("access.role_assignments", "access.principals");
        for stopped in [
            KeysError::ReadableValues {
                column: NOTE.full_name(),
            },
            KeysError::UnsignedRows { table },
            KeysError::UnsignedList { list, table },
        ] {
            let said = stopped.to_string();
            // With a space on either side, a terminal opens all of it, and no
            // more.
            assert!(said.contains(&format!(" {steps} ")), "{said}");
            assert!(said.contains(&format!(" {start_again} ")), "{said}");
        }
    }

    /// But for the row policies, which hide nothing from it there.
    #[test]
    fn a_change_across_tenants_has_the_limits_of_any_other() {
        let without_policies = BEGIN_CHANGE.replace("SET LOCAL row_security = off; ", "");
        assert_eq!(BEGIN_CHANGE_ACROSS_TENANTS, without_policies);
    }

    #[test]
    fn only_what_a_live_version_encrypted_counts_while_encryption_is_on() {
        let root = RootKeys::random();
        let row = Uuid::now_v7();
        let live = version(&root, 2, Standing::Live);
        let retired = version(&root, 1, Standing::Retired);
        let (new, old) = (
            sealed(&live, &NOTE, row, "new"),
            sealed(&retired, &NOTE, row, "old"),
        );
        let locked = |retired| Version::Locked { retired };
        let versions = [
            (1, retired),
            (2, live),
            (4, locked(false)),
            (5, locked(true)),
        ];
        let keys = opener(EncryptionMode::On, versions);
        let open = |version: Option<i32>, sealed: Option<&[u8]>, readable| {
            let row = keys.row(row, version);
            let found = row.open_in_place(&NOTE, sealed, Some(readable));
            if let Some(sealed) = sealed {
                let alone = row.open_text(&NOTE, sealed).map(Some);
                assert_eq!(found, alone, "whatever the readable column holds");
            }
            found
        };

        assert_eq!(open(Some(2), Some(&new), ""), Ok(Some("new".to_owned())));
        assert_eq!(
            open(Some(2), Some(&new), "mine"),
            Ok(Some("new".to_owned()))
        );
        for version in [None, Some(0), Some(1), Some(2)] {
            assert_eq!(open(version, None, ""), Ok(None), "there is no value");
        }
        for (version, sealed, found) in [
            (None, None, Why::Readable),
            (None, Some(new.as_slice()), Why::NoVersion),
            (Some(0), None, Why::Readable),
            // As where another column of the row was encrypted first.
            (Some(2), None, Why::Readable),
            (Some(0), Some(b"mine".as_slice()), Why::NoVersion),
            (Some(-1), Some(&new), Why::NoVersion),
            (Some(1), Some(&old), Why::RetiredVersion(1)),
            (Some(2), Some(&old), Why::Changed(2)),
            (Some(2), Some(b"mine"), Why::Changed(2)),
            (Some(3), Some(&new), Why::NoSuchVersion(3)),
            (Some(4), Some(&new), Why::LockedVersion(4)),
            (Some(5), Some(&new), Why::GivenUpVersion(5)),
        ] {
            assert_eq!(why(open(version, sealed, "mine")), Some(found));
        }
    }

    /// A message is written anew by nobody, so what a retired version
    /// encrypted counts there. Nothing else that would not count does.
    #[test]
    fn a_retired_versions_values_count_for_who_asks_for_them() {
        let root = RootKeys::random();
        let row = Uuid::now_v7();
        let retired = version(&root, 1, Standing::Retired);
        let old = sealed(&retired, &NOTE, row, "old");
        let keys = opener(EncryptionMode::On, [(1, retired)]);
        let open = |keys: &Opener, sealed: &[u8], readable| {
            keys.row(row, 1)
                .open_in_place(&NOTE, Some(sealed), Some(readable))
        };

        assert_eq!(why(open(&keys, &old, "")), Some(Why::RetiredVersion(1)));
        let keys = keys.with_retired();
        assert_eq!(open(&keys, &old, "mine"), Ok(Some("old".to_owned())));
        assert_eq!(why(open(&keys, b"mine", "mine")), Some(Why::Changed(1)));
    }

    #[test]
    fn readable_and_retired_values_still_count_while_encryption_is_both_or_off() {
        let root = RootKeys::random();
        let row = Uuid::now_v7();
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            let retired = version(&root, 1, Standing::Retired);
            let old = sealed(&retired, &NOTE, row, "old");
            let changed = opener(mode, [(1, version(&root, 1, Standing::Live))]);
            assert_eq!(
                why(changed.row(row, 1).open_text(&NOTE, &old)),
                Some(Why::Changed(1)),
                "a changed value never counts"
            );
            // It may count, once the settings have the root key.
            let locked = opener(mode, [(1, Version::Locked { retired: true })]);
            let found = why(locked.row(row, 1).open_text(&NOTE, &old));
            assert_eq!(found, Some(Why::LockedVersion(1)), "{mode:?}");

            let keys = opener(mode, [(1, retired)]);
            let open = |version: Option<i32>, sealed: Option<&[u8]>, readable| {
                keys.row(row, version)
                    .open_in_place(&NOTE, sealed, Some(readable))
                    .expect("it counts")
            };
            for version in [None, Some(0), Some(1)] {
                let from_before = open(version, None, "from before");
                assert_eq!(from_before.as_deref(), Some("from before"), "{version:?}");
            }
            for version in [None, Some(0)] {
                assert_eq!(open(version, None, "").as_deref(), Some(""), "a text too");
                let alone = keys.row(row, version).open_text(&NAME, b"plain");
                assert_eq!(alone.as_deref(), Ok("plain"));
            }
            assert_eq!(open(Some(1), None, ""), None);
            assert_eq!(open(Some(1), Some(&old), "").as_deref(), Some("old"));
            assert_eq!(open(Some(1), Some(&old), "old").as_deref(), Some("old"));
        }
    }

    /// Somebody who can write to the table puts a value of theirs beside an
    /// encrypted one, and waits until an operator sets `both`.
    #[test]
    fn while_both_a_readable_value_counts_beside_an_encrypted_one_only_if_it_is_the_same() {
        let root = RootKeys::random();
        let row = Uuid::now_v7();
        let live = version(&root, 1, Standing::Live);
        let hers = sealed(&live, &NOTE, row, "hers");
        let Version::Open(_, key) = &live else {
            panic!("it is open");
        };
        let of = |mode| opener(mode, [(1, Version::Open(Standing::Live, Arc::clone(key)))]);
        let (both, off) = (of(EncryptionMode::Both), of(EncryptionMode::Off));
        let open = |keys: &Opener, version: Option<i32>, sealed, readable| {
            let opened = keys.row(row, version);
            opened
                .open_in_place(&NOTE, Some(sealed), Some(readable))
                .map_err(|unopened| unopened.why)
        };

        for (version, sealed, refused) in [
            (Some(1), hers.as_slice(), Why::Differs),
            (Some(1), b"junk", Why::Changed(1)),
            (Some(7), &hers, Why::NoSuchVersion(7)),
            (Some(0), &hers, Why::NoVersion),
            (None, &hers, Why::NoVersion),
        ] {
            assert_eq!(open(&both, version, sealed, "eve's"), Err(refused.clone()));
            let theirs = open(&off, version, sealed, "eve's");
            assert_eq!(theirs, Ok(Some("eve's".to_owned())), "`off` is off");
            if refused == Why::Differs {
                continue;
            }
            // Nor does it count alone, or with the right text beside it.
            for keys in [&both, &off] {
                assert_eq!(open(keys, version, sealed, ""), Err(refused.clone()));
            }
            assert_eq!(open(&both, version, sealed, "hers"), Err(refused));
        }
    }

    /// Where the readable column may be null, a null is no value, and an
    /// empty text is one.
    #[test]
    fn a_null_is_no_value_and_an_empty_text_is_one_where_the_column_may_be_null() {
        let root = RootKeys::random();
        let id = Uuid::now_v7();
        let keys = |mode| opener(mode, [(1, version(&root, 1, Standing::Live))]);
        let live = keys(EncryptionMode::On);
        let Some(Version::Open(_, key)) = live.versions.found.get(&1) else {
            panic!("it is open");
        };
        let place = place(&NICK, id, &[]).expect("tied to nothing");
        let sealed = key.values.seal(&place, b"");
        let open = |keys: &Opener, version: Option<i32>, sealed, readable| {
            let opened = keys.row(id, version).open_in_place(&NICK, sealed, readable);
            opened.map_err(|unopened| unopened.why)
        };
        let empty = Ok(Some(String::new()));

        assert_eq!(open(&live, Some(1), Some(sealed.as_slice()), None), empty);
        for version in [None, Some(0), Some(1)] {
            assert_eq!(open(&live, version, None, None), Ok(None));
            assert_eq!(
                open(&live, version, None, Some("")),
                Err(Why::Readable),
                "somebody put it there"
            );
        }
        let live = version(&root, 1, Standing::Live);
        let Version::Open(_, key) = &live else {
            panic!("it is open");
        };
        let ada = key.values.seal(&place, b"ada");
        for mode in [EncryptionMode::Both, EncryptionMode::Off] {
            let keys = opener(mode, [(1, Version::Open(Standing::Live, Arc::clone(key)))]);
            for version in [None, Some(0), Some(1)] {
                assert_eq!(open(&keys, version, None, None), Ok(None), "{mode:?}");
                assert_eq!(open(&keys, version, None, Some("")), empty, "{mode:?}");
            }
            let found = open(&keys, Some(1), Some(ada.as_slice()), None);
            assert_eq!(found, Ok(Some("ada".to_owned())), "{mode:?}");
            let beside = open(&keys, Some(1), Some(ada.as_slice()), Some(""));
            let expected = if mode == EncryptionMode::Off {
                empty.clone()
            } else {
                Err(Why::Differs)
            };
            assert_eq!(beside, expected, "an empty text is another value: {mode:?}");
        }
    }

    #[test]
    fn a_value_opens_in_its_own_row_and_column_alone() {
        let root = RootKeys::random();
        let (row, other_row) = (Uuid::now_v7(), Uuid::now_v7());
        let live = version(&root, 1, Standing::Live);
        let note = sealed(&live, &NOTE, row, "hers");
        let keys = opener(EncryptionMode::On, [(1, live)]);

        let elsewhere = [(other_row, NOTE), (row, NAME)];

        for (id, column) in elsewhere {
            let opened = keys.row(id, 1).open_text(&column, &note);
            assert_eq!(why(opened), Some(Why::Changed(1)));
        }
        let opened = keys.row(row, 1).open_text(&NOTE, &note);
        assert_eq!(opened.as_deref(), Ok("hers"));
    }

    /// The second list would take the place of the first, and the value count
    /// beside anything that this one names.
    #[test]
    #[should_panic(expected = "name all of it at once")]
    fn what_a_columns_values_are_tied_to_is_named_once() {
        let _ = LINK.tied_to(&["name"]);
    }

    #[test]
    fn a_tied_value_opens_only_beside_what_its_row_held() {
        let root = RootKeys::random();
        let (row, owner, other) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let live = version(&root, 1, Standing::Live);
        let Version::Open(_, key) = &live else {
            panic!("it is open");
        };
        let key = Arc::clone(key);
        let keys = opener(EncryptionMode::On, [(1, live)]);
        let opened = |written: &[Tie<'_>], read: &[Tie<'_>]| {
            let place = place(&LINK, row, written).expect("both ties");
            let sealed = key.values.seal(&place, b"a link");
            why(keys.row(row, 1).tied_to(read).open(&LINK, &sealed))
        };
        let address = ("address", Some(b"ada@example.com".as_slice()));
        let hers = ("owner_id", Some(owner.as_bytes().as_slice()));
        let nobodys = ("owner_id", None);

        assert_eq!(opened(&[address, hers], &[address, hers]), None);
        assert_eq!(opened(&[address, nobodys], &[address, nobodys]), None);
        let in_another_order = [hers, ("name", None), address];
        assert_eq!(opened(&[address, hers], &in_another_order), None);
        for (written, read) in [
            (
                hers,
                [("address", Some(b"eve@example.com".as_slice())), hers],
            ),
            (hers, [address, ("owner_id", Some(other.as_bytes()))]),
            (hers, [address, nobodys]),
            (nobodys, [address, ("owner_id", Some(b""))]),
        ] {
            let found = opened(&[address, written], &read);
            assert_eq!(found, Some(Why::Changed(1)), "{written:?} {read:?}");
        }
        let forgotten = opened(&[address, hers], &[address]);
        assert_eq!(forgotten, Some(Why::NotTied("owner_id")));
    }

    /// What was written before there were tenants opens beside the zeros that
    /// its row has had since, and what is a tenant's in no other's row.
    #[test]
    fn a_value_is_tied_to_its_rows_tenant_once_there_is_one() {
        const BEFORE: EncryptedColumn =
            EncryptedColumn::new("things.things", "link").tied_to(&["owner_id"]);
        const SINCE: EncryptedColumn =
            EncryptedColumn::new("things.things", "link").tied_to(&["owner_id", "tenant_id"]);
        let root = RootKeys::random();
        let (row, owner) = (Uuid::now_v7(), Uuid::now_v7());
        let live = version(&root, 1, Standing::Live);
        let Version::Open(_, key) = &live else {
            panic!("it is open");
        };
        let key = Arc::clone(key);
        let keys = opener(EncryptionMode::On, [(1, live)]);
        let hers = ("owner_id", Some(owner.as_bytes().as_slice()));
        let (nil, acme, globex) = (Uuid::nil(), Uuid::now_v7(), Uuid::now_v7());
        let of = |tenant: &'static str, id: Option<&Uuid>| {
            let id = id.map(|id| id.as_bytes().to_vec());
            (tenant, id)
        };
        let opened = |written: &EncryptedColumn, whose: Option<&Uuid>, read: Option<&Uuid>| {
            let (written_in, read_in) = (of("tenant_id", whose), of("tenant_id", read));
            let ties = [hers, (written_in.0, written_in.1.as_deref())];
            let place = place(written, row, &ties).expect("its ties");
            let sealed = key.values.seal(&place, b"a link");
            let ties = [hers, (read_in.0, read_in.1.as_deref())];
            why(keys.row(row, 1).tied_to(&ties).open(&SINCE, &sealed))
        };

        for nobodys in [None, Some(&nil)] {
            assert_eq!(opened(&BEFORE, None, nobodys), None);
            assert_eq!(opened(&SINCE, nobodys, Some(&nil)), None);
            let taken = opened(&SINCE, nobodys, Some(&acme));
            assert_eq!(taken, Some(Why::Changed(1)));
            let let_go = opened(&SINCE, Some(&acme), nobodys);
            assert_eq!(let_go, Some(Why::Changed(1)));
        }
        assert_eq!(opened(&SINCE, Some(&acme), Some(&acme)), None);
        let moved = opened(&SINCE, Some(&acme), Some(&globex));
        assert_eq!(moved, Some(Why::Changed(1)));
    }

    #[test]
    fn a_value_that_may_count_again_is_not_gone_for_good() {
        let unopened = |why| Unopened {
            table: NOTE.table,
            column: NOTE.name,
            row: Uuid::now_v7(),
            why,
        };

        for why in [Why::Changed(1), Why::RetiredVersion(1), Why::NoText] {
            assert!(unopened(why.clone()).is_for_good(), "{why:?}");
        }
        for why in [
            Why::Readable,
            Why::NoVersion,
            Why::NoSuchVersion(1),
            Why::LockedVersion(1),
            Why::GivenUpVersion(1),
            Why::NotTied("owner_id"),
            Why::Differs,
        ] {
            let lacks_one = why == Why::LockedVersion(1);
            assert!(!unopened(why.clone()).is_for_good(), "{why:?}");
            assert_eq!(unopened(why).lacks_a_root_key(), lacks_one);
        }
    }

    #[test]
    fn what_does_not_open_says_where_it_is_and_nothing_of_what_it_holds() {
        let row = Uuid::now_v7();
        let keys = opener(EncryptionMode::On, []);

        let unopened = keys
            .row(row, None)
            .open_in_place(&NOTE, Some(b"a phone number"), Some("a phone number"))
            .expect_err("it is readable");

        let text = format!("{unopened} {unopened:?}");
        assert!(text.contains("things.things.encrypted_note"));
        assert!(text.contains(&row.to_string()));
        assert!(!text.contains("phone number"));
    }

    /// Rows from before, and those written while encryption was off, open
    /// while no key can be read.
    #[tokio::test]
    async fn readable_rows_need_no_key() {
        let nowhere = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none");
        let keys = unread_module_keys(&nowhere.expect("a pool"), "things", LISTED);

        let opener = keys.to_read([None, Some(0)]).await;

        opener.expect("it asks the database for nothing");
    }

    mod postgres {
        use std::sync::atomic::{AtomicBool, Ordering};

        use sqlx::{
            PgPool,
            postgres::{PgPoolOptions, PgSslMode},
        };
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::{TcpListener, TcpStream},
            sync::Notify,
            task::JoinHandle,
        };

        use super::*;
        use crate::{
            config::EncryptionConfig,
            crypto::Mark,
            testing::{
                encrypted_columns_are_there, is_readable_in, that_hardly_waits_for_locks,
                the_trigger_for, with_read_only_reader,
            },
        };

        /// Makes the tables of a module called things.
        async fn migrate(pool: &PgPool) {
            for statement in [
                "CREATE SCHEMA things",
                DATA_KEYS,
                CHANGES,
                "CREATE TABLE things.things (id UUID PRIMARY KEY, name BYTEA, \
                     note TEXT NOT NULL DEFAULT '', encrypted_note BYTEA, \
                     nick TEXT, encrypted_nick BYTEA, link BYTEA, \
                     address TEXT, owner_id UUID, key_version INTEGER)",
                "CREATE INDEX things_key_version_idx ON things.things (key_version)",
                "CREATE INDEX things_note_idx ON things.things (id) WHERE note <> ''",
                "CREATE INDEX things_nick_idx ON things.things (id) WHERE nick IS NOT NULL",
            ] {
                run(pool, statement).await;
            }
            for statement in the_trigger_for("things.things", LISTED) {
                run(pool, &statement).await;
            }
        }

        async fn run(pool: &PgPool, statement: &str) {
            let done = sqlx::raw_sql(sqlx::AssertSqlSafe(statement.to_owned()));
            done.execute(pool).await.expect(statement);
        }

        async fn start(pool: &PgPool, encryption: &Encryption) -> Result<ModuleKeys, KeysError> {
            let database = with_read_only_reader(pool.clone());
            ModuleKeys::start("things", database, LISTED, encryption).await
        }

        fn encryption(mode: EncryptionMode, key: Option<&str>, previous: &[&str]) -> Encryption {
            Encryption::new(&EncryptionConfig {
                mode,
                key: key.map(str::to_owned),
                previous_keys: previous.iter().map(|&key| key.to_owned()).collect(),
            })
            .expect("root keys that will do")
        }

        fn a_root_key() -> String {
            format!("{}{}", Uuid::new_v4(), Uuid::new_v4())
        }

        async fn versions(pool: &PgPool) -> Vec<i32> {
            sqlx::query_scalar("SELECT version FROM things.data_keys ORDER BY version")
                .fetch_all(pool)
                .await
                .expect("the versions")
        }

        /// Saves a row whose note `keys` encrypt.
        async fn save(pool: &PgPool, keys: &ModuleKeys, note: &str) -> Uuid {
            let id = Uuid::now_v7();
            let key = keys.to_write().await.expect("a key to write with");
            let row = key.row(id);
            let note = row.seal_in_place(&NOTE, note).expect("sealed");
            sqlx::query(
                "INSERT INTO things.things (id, note, encrypted_note, key_version) \
                 VALUES ($1, $2, $3, $4)",
            )
            .bind(id)
            .bind(note.readable)
            .bind(note.sealed)
            .bind(row.version())
            .execute(pool)
            .await
            .expect("insert");
            id
        }

        /// The note of the row `id`, as `keys` read it.
        async fn note(
            pool: &PgPool,
            keys: &ModuleKeys,
            id: Uuid,
        ) -> Result<Option<String>, Unopened> {
            let (note, sealed, version): (String, Option<Vec<u8>>, Option<i32>) = sqlx::query_as(
                "SELECT note, encrypted_note, key_version FROM things.things WHERE id = $1",
            )
            .bind(id)
            .fetch_one(pool)
            .await
            .expect("the row");
            let opener = keys.to_read([version]).await.expect("the keys");
            let row = opener.row(id, version);
            row.open_in_place(&NOTE, sealed.as_deref(), Some(&note))
        }

        /// Lets `time` pass for the keys at hand, and for nothing else.
        async fn pass(time: Duration) {
            tokio::time::pause();
            tokio::time::advance(time).await;
            tokio::time::resume();
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn instances_that_start_at_once_share_one_key(pool: PgPool) {
            migrate(&pool).await;
            let encryption = Encryption::for_tests();

            let (a, b, c, d) = tokio::try_join!(
                start(&pool, &encryption),
                start(&pool, &encryption),
                start(&pool, &encryption),
                start(&pool, &encryption),
            )
            .expect("each starts");

            let instances = [a, b, c, d];
            assert_eq!(versions(&pool).await, [1]);
            for one in &instances {
                let id = save(&pool, one, "ours").await;
                for other in &instances {
                    assert_eq!(note(&pool, other, id).await, Ok(Some("ours".to_owned())));
                }
            }
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn does_not_start_without_the_root_key_that_locked_a_version(pool: PgPool) {
            migrate(&pool).await;
            let (first, second) = (a_root_key(), a_root_key());
            let on = |key, previous| encryption(EncryptionMode::On, Some(key), previous);
            let keys = start(&pool, &on(&first, &[])).await.expect("a first start");
            save(&pool, &keys, "encrypted").await;

            for mode in MODES {
                let other = encryption(mode, Some(&second), &[]);
                let error = start(&pool, &other).await.expect_err("another root key");
                assert!(matches!(error, KeysError::WrongRootKey { version: 1, .. }));
                let error = error.to_string();
                assert!(error.starts_with("APP_ENCRYPTION_KEY is not the key"));
                assert!(!error.contains(&first) && !error.contains(&second));
            }
            let none = encryption(EncryptionMode::Off, None, &[]);
            let error = start(&pool, &none).await.expect_err("no root key");
            assert!(matches!(error, KeysError::NoRootKey { version: 1, .. }));
            start(&pool, &on(&second, &[&first]))
                .await
                .expect("the one before still opens what it locked");
            assert_eq!(versions(&pool).await, [1]);

            // Once no row needs it, a root key that is gone is missed only by
            // who would encrypt.
            run(&pool, "DELETE FROM things.things").await;
            start(&pool, &none).await.expect("nothing is encrypted");
            for mode in [EncryptionMode::On, EncryptionMode::Both] {
                let other = encryption(mode, Some(&second), &[]);
                let error = start(&pool, &other).await.expect_err("another root key");
                assert!(matches!(error, KeysError::WrongRootKey { version: 1, .. }));
            }
        }

        /// Not a year later, when somebody changes the key.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn does_not_start_without_a_table_for_the_record_of_a_new_key(pool: PgPool) {
            migrate(&pool).await;
            run(&pool, "DROP TABLE things.changes").await;

            for mode in MODES {
                let encryption = Encryption::for_tests().with_mode(mode);
                let error = start(&pool, &encryption).await.expect_err("no table");
                assert!(matches!(error, KeysError::NoChanges { module: "things" }));
                assert!(error.to_string().contains("no table things.changes"));
            }
            assert!(versions(&pool).await.is_empty());
        }

        /// A task that kept what it writes with for too long, or that was
        /// held up, would write with a version that is retired by then.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn what_encrypts_a_row_stops_after_half_an_hour(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let keys = start(&pool, &on).await.expect("it starts");
            let off = start(&pool, &on.with_mode(EncryptionMode::Off)).await;
            let off = off.expect("it starts");
            let (sealer, readable) = (keys.to_write().await, off.to_write().await);
            let (sealer, readable) = (sealer.expect("a key"), readable.expect("none"));
            let seal = |sealer: &Sealer| {
                let sealed = sealer.row(Uuid::now_v7()).seal(&NAME, b"a value");
                sealed.map_err(|error| format!("{error:?}"))
            };
            seal(&sealer).expect("right away");

            pass(SEALS_FOR - Duration::from_secs(60)).await;
            seal(&sealer).expect("a while later");
            pass(Duration::from_secs(61)).await;

            let error = seal(&sealer).expect_err("too late");
            assert!(error.contains("taken more than"), "{error}");
            seal(&readable).expect("no key, and none to replace");
            let sealer = keys.to_write().await.expect("a key");
            seal(&sealer).expect("one that was asked for again");
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn off_needs_no_root_key_until_something_is_encrypted(pool: PgPool) {
            migrate(&pool).await;
            let off = encryption(EncryptionMode::Off, None, &[]);

            let keys = start(&pool, &off).await.expect("it starts");

            assert!(versions(&pool).await.is_empty(), "and makes no key");
            let id = save(&pool, &keys, "readable").await;
            assert_eq!(
                note(&pool, &keys, id).await,
                Ok(Some("readable".to_owned()))
            );
            let stored: (String, Option<Vec<u8>>) =
                sqlx::query_as("SELECT note, encrypted_note FROM things.things")
                    .fetch_one(&pool)
                    .await
                    .expect("the row");
            assert_eq!(stored, ("readable".to_owned(), None), "it is there once");
        }

        /// What each mode writes, read in each: `off`'s rows stop counting
        /// once encryption is on, and nothing else does.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_change_of_the_setting_loses_only_readable_rows_and_only_to_on(pool: PgPool) {
            migrate(&pool).await;
            let mut instances = Vec::new();
            for mode in MODES {
                let encryption = Encryption::for_tests().with_mode(mode);
                instances.push((mode, start(&pool, &encryption).await.expect("it starts")));
            }

            for (written, writer) in &instances {
                let id = save(&pool, writer, "kept").await;
                for (read, reader) in &instances {
                    let found = note(&pool, reader, id).await;
                    if (*written, *read) == (EncryptionMode::Off, EncryptionMode::On) {
                        assert_eq!(why(found), Some(Why::Readable));
                    } else {
                        assert_eq!(found, Ok(Some("kept".to_owned())), "{written:?} {read:?}");
                    }
                }
            }
            let readable: Vec<(String, i32)> =
                sqlx::query_as("SELECT note, key_version FROM things.things ORDER BY id")
                    .fetch_all(&pool)
                    .await
                    .expect("the rows");
            let expected = [("", 1), ("kept", 1), ("kept", 0)];
            assert_eq!(
                readable,
                expected.map(|(note, version)| (note.to_owned(), version))
            );
        }

        /// As while the root key and `both` are rolled out: a worker that is
        /// deployed last has neither yet, and reads what the others write.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn an_instance_without_a_root_key_reads_what_is_readable_too(pool: PgPool) {
            migrate(&pool).await;
            let no_key = encryption(EncryptionMode::Off, None, &[]);
            let late = start(&pool, &no_key)
                .await
                .expect("nothing needs a key yet");
            let on = Encryption::for_tests();
            let both = start(&pool, &on.clone().with_mode(EncryptionMode::Both)).await;
            let on = start(&pool, &on).await.expect("it starts");
            let readable = save(&pool, &both.expect("it starts"), "kept").await;
            let encrypted = save(&pool, &on, "hidden").await;

            let found = note(&pool, &late, readable).await;
            assert_eq!(found, Ok(Some("kept".to_owned())));
            let found = note(&pool, &late, encrypted).await;
            assert_eq!(why(found), Some(Why::LockedVersion(1)));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn on_does_not_begin_while_values_would_stop_counting(pool: PgPool) {
            migrate(&pool).await;
            run(
                &pool,
                "INSERT INTO things.things (id, note) VALUES (gen_random_uuid(), 'from before')",
            )
            .await;
            let on = Encryption::for_tests();
            let refused = async || {
                let error = start(&pool, &on).await.expect_err("a readable value");
                assert!(
                    matches!(error, KeysError::ReadableValues { column } if column == NOTE.full_name())
                );
                let error = error.to_string();
                assert!(error.contains("things.things.encrypted_note"));
                assert!(error.contains("set it to `both`"));
            };

            refused().await;
            assert!(versions(&pool).await.is_empty(), "and has made no key");

            let both = on.clone().with_mode(EncryptionMode::Both);
            let keys = start(&pool, &both).await.expect("both starts");
            save(&pool, &keys, "encrypted").await;
            refused().await;
            for change in [
                "UPDATE things.things SET key_version = 0 WHERE key_version IS NULL",
                // No version that Bento ever names.
                "UPDATE things.things SET key_version = -1 WHERE key_version = 0",
                // Another column of the row was encrypted, and not this one.
                "UPDATE things.things SET key_version = 1 WHERE key_version = -1",
            ] {
                run(&pool, change).await;
                refused().await;
            }
            run(
                &pool,
                "UPDATE things.things SET note = '', key_version = NULL \
                 WHERE encrypted_note IS NULL",
            )
            .await;
            start(&pool, &on)
                .await
                .expect("a row that holds no text loses none");
        }

        /// Where the readable column may be null, an empty text is a value as
        /// well, and would stop counting.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn on_does_not_begin_while_a_text_would_stop_counting_that_may_be_null(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            run(
                &pool,
                "INSERT INTO things.things (id) VALUES (gen_random_uuid())",
            )
            .await;
            start(&pool, &on).await.expect("the row has no value");

            for readable in [
                "UPDATE things.things SET nick = 'ada'",
                "UPDATE things.things SET nick = ''",
                "UPDATE things.things SET key_version = 0",
                // Another column of the row was encrypted, and not this one.
                "UPDATE things.things SET key_version = 1",
                "UPDATE things.things SET key_version = 0, encrypted_nick = 'ada'",
            ] {
                run(&pool, readable).await;
                let error = start(&pool, &on).await.expect_err(readable);
                assert!(
                    matches!(error, KeysError::ReadableValues { column } if column == NICK.full_name())
                );
            }
            run(&pool, "UPDATE things.things SET key_version = 1").await;
            start(&pool, &on)
                .await
                .expect("what is encrypted beside it counts");
        }

        /// A column that replaces none was empty in the rows from before,
        /// so nothing in them stops counting.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_new_column_has_no_rows_from_before(pool: PgPool) {
            migrate(&pool).await;
            run(
                &pool,
                "INSERT INTO things.things (id) VALUES (gen_random_uuid())",
            )
            .await;
            let on = Encryption::for_tests();
            let start =
                async || ModuleKeys::start("things", pool.clone().into(), &[NAME][..], &on).await;

            start().await.expect("it starts");
            run(&pool, "UPDATE things.things SET key_version = 0").await;
            start().await.expect("the row has no name");
            run(&pool, "UPDATE things.things SET name = 'readable'").await;

            let refused = async || {
                let error = start().await.expect_err("a name written while it was off");
                assert!(
                    matches!(error, KeysError::ReadableValues { column } if column == NAME.full_name())
                );
            };
            refused().await;
            run(&pool, "UPDATE things.things SET key_version = -1").await;
            refused().await;
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn makes_no_new_key_where_the_one_that_rows_need_is_gone(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let keys = start(&pool, &on).await.expect("it starts");
            save(&pool, &keys, "kept").await;
            run(&pool, "DELETE FROM things.data_keys").await;

            for mode in MODES {
                let error = start(&pool, &on.clone().with_mode(mode)).await;
                assert!(matches!(
                    error.expect_err("the key is gone"),
                    KeysError::LostKey {
                        module: "things",
                        table: "things.things"
                    }
                ));
            }
            // One that runs already goes on for a minute, and then stops
            // encrypting: a new key would hide the loss.
            keys.to_write().await.expect("the key at hand");
            pass(RECENT).await;
            assert!(keys.to_write().await.is_err());
            assert!(versions(&pool).await.is_empty());
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_start_notices_that_any_version_which_rows_need_is_gone(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let keys = start(&pool, &on).await.expect("it starts");
            for version in [2, 3, 6] {
                keys.make(version).await.expect("a version");
            }
            run(&pool, "DELETE FROM things.data_keys WHERE version = 2").await;
            let id = save(&pool, &keys, "kept").await;

            for (version, is_there) in [
                (1, true),
                (2, false),
                (3, true),
                (4, false),
                (5, false),
                (6, true),
                (7, false),
                (i32::MAX, false),
            ] {
                sqlx::query("UPDATE things.things SET key_version = $1 WHERE id = $2")
                    .bind(version)
                    .bind(id)
                    .execute(&pool)
                    .await
                    .expect("update");
                let started = start(&pool, &on).await;
                assert_eq!(started.is_ok(), is_there, "version {version}");
                let lost = matches!(started, Err(KeysError::LostKey { .. }));
                assert_eq!(lost, !is_there, "version {version}");
            }
        }

        /// Else it would say that a key is lost which has just been made.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_start_reads_again_when_a_row_has_a_newer_version(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let mut writing = pool.begin().await.expect("begin");
            sqlx::query("LOCK TABLE things.things")
                .execute(&mut *writing)
                .await
                .expect("lock");

            // It has read that there is no version, and waits for the rows.
            let starts = {
                let (pool, on) = (pool.clone(), on.clone());
                tokio::spawn(async move { start(&pool, &on).await })
            };
            let waits = "SELECT EXISTS (SELECT 1 FROM pg_locks \
                         WHERE relation = 'things.things'::regclass AND NOT granted)";
            while !sqlx::query_scalar::<_, bool>(waits)
                .fetch_one(&pool)
                .await
                .expect("the locks")
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let another = ModuleKeys::unread("things", pool.clone().into(), LISTED, &on);
            another.make(1).await.expect("another instance's version");
            sqlx::query(
                "INSERT INTO things.things (id, encrypted_note, key_version) \
                 VALUES (gen_random_uuid(), 'encrypted', 1)",
            )
            .execute(&mut *writing)
            .await
            .expect("a row that it wrote");
            writing.commit().await.expect("commit");

            starts.await.expect("no panic").expect("it starts");
            assert_eq!(versions(&pool).await, [1]);
        }

        /// As while a migration holds the table for a moment.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_new_version_waits_for_longer_than_a_session_waits_for_a_lock(pool: PgPool) {
            migrate(&pool).await;
            let hasty = that_hardly_waits_for_locks(&pool);
            let keys = ModuleKeys::unread("things", hasty.into(), LISTED, &Encryption::for_tests());
            let mut locking = pool.begin().await.expect("begin");
            sqlx::query("LOCK TABLE things.data_keys")
                .execute(&mut *locking)
                .await
                .expect("lock");

            let (made, ()) = tokio::join!(keys.make(1), async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                locking.rollback().await.expect("rollback");
            });

            assert!(made.expect("it waits"), "nobody else made it");
            assert_eq!(versions(&pool).await, [1]);
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn makes_the_next_version_where_each_one_was_retired(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            start(&pool, &on).await.expect("it starts");
            let root = on.root.as_ref().expect("a root key");
            sqlx::query(
                "UPDATE things.data_keys SET version = 4, locked_key = $1, retired_at = now()",
            )
            .bind(root.lock("things", 4, Standing::Retired, &DataSecret::random()))
            .execute(&pool)
            .await
            .expect("retire");

            let keys = start(&pool, &on).await.expect("it starts again");

            assert_eq!(versions(&pool).await, [4, 5]);
            let id = save(&pool, &keys, "kept").await;
            assert_eq!(note(&pool, &keys, id).await, Ok(Some("kept".to_owned())));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn says_to_migrate_where_the_table_is_missing(pool: PgPool) {
            let error = start(&pool, &Encryption::for_tests())
                .await
                .expect_err("no schema");
            assert!(matches!(error, KeysError::NoTable { module: "things" }));

            run(&pool, "CREATE SCHEMA things").await;
            let error = start(&pool, &Encryption::for_tests())
                .await
                .expect_err("no table");
            assert!(matches!(error, KeysError::NoTable { module: "things" }));
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_new_version_is_read_at_once_and_written_with_within_a_minute(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let (one, other) = tokio::try_join!(start(&pool, &on), start(&pool, &on)).unwrap();
            let old = save(&pool, &one, "old").await;

            one.make(2).await.expect("a new version");
            one.read_since(Instant::now(), None).await.expect("read");
            let new = save(&pool, &one, "new").await;

            let version = |keys: &ModuleKeys| {
                let keys = keys.clone();
                async move { keys.to_write().await.expect("a key").row(new).version() }
            };
            assert_eq!(version(&one).await, 2);
            assert_eq!(version(&other).await, 1, "it has not heard of it");
            assert_eq!(note(&pool, &other, new).await, Ok(Some("new".to_owned())));
            assert_eq!(version(&other).await, 2, "now it has");
            for keys in [&one, &other] {
                assert_eq!(note(&pool, keys, old).await, Ok(Some("old".to_owned())));
            }

            one.make(3).await.expect("another");
            pass(RECENT - Duration::from_secs(5)).await;
            assert_eq!(version(&other).await, 2, "not yet");
            pass(Duration::from_secs(5)).await;
            assert_eq!(
                version(&other).await,
                3,
                "after a minute, without a row to read"
            );
        }

        /// A row whose version nobody made is asked for once, and is no
        /// reason to stop.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_version_that_is_nowhere_does_not_open(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let id = save(&pool, &keys, "kept").await;
            run(&pool, "UPDATE things.things SET key_version = 9").await;

            let found = note(&pool, &keys, id).await;

            assert_eq!(why(found), Some(Why::NoSuchVersion(9)));
        }

        /// Else the adapters' tests, which ask it, would pass whatever they
        /// store.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn what_is_stored_as_it_is_is_found_readable(pool: PgPool) {
            migrate(&pool).await;
            let note = "\"Ada\", née Byron\n";
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            save(&pool, &keys, note).await;
            assert!(!is_readable_in(&pool, "things.things", note).await);

            for column in [
                "UPDATE things.things SET note = 'Dear ' || $1",
                "UPDATE things.things SET note = '', name = 'Dear ' || convert_to($1, 'UTF8')",
            ] {
                sqlx::query(column)
                    .bind(note)
                    .execute(&pool)
                    .await
                    .expect(column);
                assert!(
                    is_readable_in(&pool, "things.things", note).await,
                    "{column}"
                );
            }
        }

        /// As when the root key was changed before every instance had the
        /// new one. The value is right, and must not be given up on.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn does_not_judge_a_value_without_the_root_key(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let elsewhere = encryption(EncryptionMode::On, Some(&a_root_key()), &[]);
            let elsewhere = ModuleKeys::unread("things", pool.clone().into(), LISTED, &elsewhere);
            elsewhere
                .make(2)
                .await
                .expect("a version under another root key");

            assert!(keys.to_read([Some(2)]).await.is_err());
            keys.to_read([Some(1), None])
                .await
                .expect("what needs another version still opens");
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn goes_on_for_ten_minutes_while_the_versions_cannot_be_read(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let mut locking = pool.begin().await.expect("begin");
            sqlx::query("LOCK TABLE things.data_keys")
                .execute(&mut *locking)
                .await
                .expect("lock");

            pass(RECENT).await;
            let asked = std::time::Instant::now();
            let (first, second) = tokio::join!(keys.to_write(), async {
                let second = keys.to_write().await;
                (second.is_ok(), asked.elapsed())
            });
            first.expect("it goes on with the version at hand");
            let (gone_on, waited) = second;
            assert!(gone_on);
            assert!(
                waited < Duration::from_secs(1),
                "without a wait: {waited:?}"
            );

            // Nor does it ask again for a while: ten more take no time.
            for _ in 0..10 {
                keys.to_write().await.expect("the version at hand");
                keys.to_read([1]).await.expect("the version at hand");
            }
            let waited = asked.elapsed();
            assert!(waited < Duration::from_secs(4), "for one read: {waited:?}");

            let shortly = Duration::from_secs(20);
            pass(USABLE - RECENT - shortly).await;
            keys.to_write()
                .await
                .expect("still, shortly before the end");
            pass(shortly).await;
            assert!(
                keys.to_write().await.is_err(),
                "it may have been retired since"
            );
            locking.rollback().await.expect("rollback");
            keys.to_write().await.expect("once they can be read again");
        }

        /// Else an instance would go on for longer than it says with a version
        /// that was retired or replaced.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn asks_again_ten_seconds_after_the_versions_could_not_be_read(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let newest = || async {
                keys.to_write()
                    .await
                    .expect("a key")
                    .row(Uuid::nil())
                    .version()
            };
            run(
                &pool,
                "ALTER TABLE things.data_keys RENAME TO data_keys_away",
            )
            .await;
            pass(RECENT).await;
            assert_eq!(newest().await, 1, "the one at hand");
            run(
                &pool,
                "ALTER TABLE things.data_keys_away RENAME TO data_keys",
            )
            .await;
            keys.make(2).await.expect("a new version");

            pass(NOT_ASKED_AGAIN_FOR - Duration::from_secs(5)).await;
            assert_eq!(newest().await, 1, "it has just asked in vain");
            pass(Duration::from_secs(5)).await;
            assert_eq!(newest().await, 2);
        }

        /// Else each would wait for the database in its turn, the last for
        /// the time of all of them.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn those_that_wait_for_a_read_fail_when_it_does(pool: PgPool) {
            migrate(&pool).await;
            let keys = start(&pool, &Encryption::for_tests()).await.expect("start");
            let mut locking = pool.begin().await.expect("begin");
            sqlx::query("LOCK TABLE things.data_keys")
                .execute(&mut *locking)
                .await
                .expect("lock");
            pass(USABLE).await;

            let asked = std::time::Instant::now();
            let writers = [(); 8].map(|()| {
                let keys = keys.clone();
                tokio::spawn(async move { keys.to_write().await.is_err() })
            });
            for writer in writers {
                assert!(
                    writer.await.expect("no panic"),
                    "there is no version to use"
                );
            }

            let waited = asked.elapsed();
            assert!(waited < Duration::from_secs(4), "for one read: {waited:?}");
            locking.rollback().await.expect("rollback");
            keys.to_write().await.expect("once they can be read again");
        }

        /// A pool of one connection to `pool`'s database, which goes silent
        /// when it begins to read the versions while `silent` is true, as
        /// after a failover that leaves nobody at its end. `asked` is told
        /// then.
        async fn through_a_relay(
            pool: &PgPool,
            silent: Arc<AtomicBool>,
            asked: Arc<Notify>,
        ) -> (PgPool, JoinHandle<()>) {
            let options = (*pool.connect_options()).clone();
            let address = (options.get_host().to_owned(), options.get_port());
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("address").port();
            let relay = tokio::spawn(async move {
                let (mut client, _) = listener.accept().await.expect("accept");
                let mut database = TcpStream::connect(address).await.expect("connect");
                let (mut asks, mut answers) = (Vec::new(), Vec::new());
                loop {
                    tokio::select! {
                        read = client.read_buf(&mut asks) => {
                            if !matches!(read, Ok(1..)) {
                                return;
                            }
                            let reads = asks.windows(15).any(|words| words == b"BEGIN READ ONLY");
                            if reads && silent.load(Ordering::SeqCst) {
                                asked.notify_one();
                                std::future::pending::<()>().await;
                            }
                            database.write_all(&asks).await.expect("the database takes it");
                            asks.clear();
                        }
                        read = database.read_buf(&mut answers) => {
                            if !matches!(read, Ok(1..)) {
                                return;
                            }
                            client.write_all(&answers).await.expect("the pool takes it");
                            answers.clear();
                        }
                    }
                }
            });
            // In clear, so that the relay can read it.
            let options = options.ssl_mode(PgSslMode::Disable);
            let options = options.host("127.0.0.1").port(port);
            let through = PgPoolOptions::new().max_connections(1);
            (through.connect_lazy_with(options), relay)
        }

        /// Else that read would hold up all the next ones, for as long as
        /// the connection stays open.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_connection_that_went_silent_holds_nobody_up_for_long(pool: PgPool) {
            migrate(&pool).await;
            let (silent, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
            let (through, relay) = through_a_relay(&pool, silent.clone(), asked.clone()).await;
            let on = Encryption::for_tests();
            let keys = ModuleKeys::start("things", through.into(), LISTED, &on);
            let keys = keys.await.expect("start");

            silent.store(true, Ordering::SeqCst);
            pass(RECENT).await;
            let silence = async {
                asked.notified().await;
                pass(READ_WITHIN).await;
            };
            let write = tokio::time::timeout(READ_WITHIN * 2, keys.to_write());
            let (key, ()) = tokio::join!(write, silence);

            key.expect("not for good")
                .expect("it goes on with the version at hand");
            relay.abort();
        }

        /// Else a module whose migrations forgot something would pass its
        /// tests.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_module_is_told_what_its_tables_lack(pool: PgPool) {
            migrate(&pool).await;
            encrypted_columns_are_there(&pool, "things", LISTED).await;

            for (change, lacks) in [
                (
                    "DROP INDEX things.things_key_version_idx",
                    "things.things has an index on key_version of every row",
                ),
                (
                    "DROP INDEX things.things_note_idx",
                    "things.things has an index on id of (note <> ''::text)",
                ),
                (
                    "ALTER TABLE things.things DROP COLUMN address",
                    "things.things has no column address",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN address TYPE TIMESTAMPTZ USING NULL",
                    "things.things.address is timestamp with time zone, whose bytes the code",
                ),
                (
                    // Postgres takes off the blanks that do not fit.
                    "ALTER TABLE things.things ALTER COLUMN address TYPE VARCHAR(9)",
                    "things.things.address is character varying(9), whose bytes the code",
                ),
                (
                    "ALTER TABLE things.things ADD FOREIGN KEY (owner_id) \
                         REFERENCES things.things ON DELETE SET NULL",
                    "things_owner_id_fkey has Postgres change a column that the value of link is",
                ),
                (
                    "ALTER TABLE things.things ADD UNIQUE (address), \
                         ADD CONSTRAINT follows FOREIGN KEY (address) \
                         REFERENCES things.things (address) ON UPDATE CASCADE",
                    "follows has Postgres change a column that the value of link is tied to",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN key_version TYPE BIGINT",
                    "things.things.key_version is bigint",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN id TYPE TEXT",
                    "things.things.id is text",
                ),
                (
                    "ALTER TABLE things.things DROP COLUMN name",
                    "things.things has no column name",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN note DROP NOT NULL",
                    "things.things.note is text, not text not null",
                ),
                (
                    "ALTER TABLE things.things ALTER COLUMN nick SET NOT NULL",
                    "things.things.nick is text not null, not text",
                ),
                (
                    "DROP INDEX things.things_nick_idx",
                    "things.things has an index on id of (nick IS NOT NULL)",
                ),
                (
                    "ALTER TABLE things.data_keys DROP CONSTRAINT data_keys_version_check",
                    "a version is above 0",
                ),
                (
                    "ALTER TABLE things.data_keys ALTER COLUMN locked_key DROP NOT NULL",
                    "a version has a key",
                ),
                (
                    "ALTER TABLE things.data_keys ALTER COLUMN created_at DROP NOT NULL",
                    "a version says when it was made",
                ),
            ] {
                run(&pool, "DROP SCHEMA things CASCADE").await;
                migrate(&pool).await;
                run(&pool, change).await;

                let pool = pool.clone();
                let check = async move {
                    encrypted_columns_are_there(&pool, "things", LISTED).await;
                };
                let refused = tokio::spawn(check).await.expect_err(change).into_panic();

                let said = refused.downcast_ref::<String>().cloned();
                let said = said.or_else(|| refused.downcast_ref::<&str>().map(|&said| said.into()));
                let said = said.expect("a message");
                assert!(said.contains(lacks), "{change}: {said}");
            }

            // With the whole row, its values go as well.
            run(&pool, "DROP SCHEMA things CASCADE").await;
            migrate(&pool).await;
            run(
                &pool,
                "ALTER TABLE things.things ADD FOREIGN KEY (owner_id) \
                     REFERENCES things.things ON DELETE CASCADE",
            )
            .await;
            encrypted_columns_are_there(&pool, "things", LISTED).await;
        }

        /// Else what a release from before changes or takes away would come
        /// back, and nobody would hear of it before.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_module_is_told_what_its_trigger_leaves_or_does_too_much(pool: PgPool) {
            migrate(&pool).await;
            let [function, _] = the_trigger_for("things.things", LISTED);
            let function = function.replace("CREATE FUNCTION", "CREATE OR REPLACE FUNCTION");
            let with = |old, new| {
                assert!(function.contains(old), "{function}");
                function.replace(old, new)
            };

            for (change, says) in [
                (
                    "DROP TRIGGER drop_the_value_before ON things.things".to_owned(),
                    "a release from before writes note alone",
                ),
                (
                    "ALTER TABLE things.things DISABLE TRIGGER USER".to_owned(),
                    "a release from before writes note alone",
                ),
                (
                    with("NEW.encrypted_nick := NULL;", ""),
                    "a release from before writes nick alone",
                ),
                (
                    // Neither is true where one of the two is a null.
                    with("NEW.nick IS DISTINCT FROM OLD.nick", "NEW.nick <> OLD.nick"),
                    "a release from before writes nick alone",
                ),
                (
                    with("NEW.encrypted_note = OLD.encrypted_note", "TRUE"),
                    "a trigger changes what is written together with note",
                ),
                (
                    with("IF dropped AND", "IF"),
                    "a trigger changes what is written together with note",
                ),
            ] {
                run(&pool, "DROP SCHEMA things CASCADE").await;
                migrate(&pool).await;
                run(&pool, &change).await;

                let pool = pool.clone();
                let check = async move {
                    encrypted_columns_are_there(&pool, "things", LISTED).await;
                };
                let refused = tokio::spawn(check).await.expect_err(&change).into_panic();

                let said = refused.downcast_ref::<String>().expect("a message");
                assert!(said.contains(says), "{change}: {said}");
            }
        }

        /// Without quotes, `user` is who is connected, and would be encrypted
        /// in the place of what the column holds.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn a_name_that_needs_quotes_is_refused(pool: PgPool) {
            const NAMED: [(&str, EncryptedColumn); 4] = [
                ("user", EncryptedColumn::new("things.things", "user")),
                ("Things", EncryptedColumn::new("things.Things", "name")),
                ("end", NAME.tied_to(&["address", "end"])),
                ("select", NOTE.in_place_of("select")),
            ];
            migrate(&pool).await;

            for (name, column) in &NAMED {
                let (pool, columns) = (pool.clone(), std::slice::from_ref(column));
                let check =
                    async move { encrypted_columns_are_there(&pool, "things", columns).await };
                let refused = tokio::spawn(check).await.expect_err(name).into_panic();

                let said = refused.downcast_ref::<String>().expect("a message");
                let expected = format!("takes `{name}` for something else");
                assert!(said.contains(&expected), "{said}");
            }
        }

        /// Else transactions that hold every connection would each wait for
        /// one more.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn reads_a_new_version_on_the_connection_of_the_transaction(pool: PgPool) {
            migrate(&pool).await;
            let on = Encryption::for_tests();
            let single = PgPoolOptions::new()
                .max_connections(1)
                .acquire_timeout(Duration::from_secs(2))
                .connect_lazy_with((*pool.connect_options()).clone());
            let database = Database::from(single.clone());
            let keys = ModuleKeys::start("things", database, LISTED, &on)
                .await
                .expect("start");
            keys.make(2).await.expect("a new version");

            let mut tx = single.begin().await.expect("begin");
            let opener = keys.to_read_on(&mut tx, [Some(2)]).await.expect("read");
            pass(RECENT).await;
            keys.to_read_on(&mut tx, [Some(2)])
                .await
                .expect("read again");
            tx.commit().await.expect("commit");

            assert!(opener.versions.found.contains_key(&2));
            single.close().await;
        }

        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn encrypts_no_column_that_is_not_on_the_list(pool: PgPool) {
            const OTHER: EncryptedColumn = EncryptedColumn::new("things.things", "other");
            const IN_PLACE: EncryptedColumn = OTHER.in_place_of("note");
            migrate(&pool).await;

            for mode in MODES {
                let encryption = Encryption::for_tests().with_mode(mode);
                let keys = start(&pool, &encryption).await.expect("start");
                let key = keys.to_write().await.expect("a key");
                let row = key.row(Uuid::now_v7());
                assert!(row.seal(&OTHER, b"value").is_err());
                assert!(row.seal_in_place(&IN_PLACE, "value").is_err());
                assert!(row.seal(&NAME, b"value").is_ok());
                assert!(row.seal_in_place(&NOTE, "value").is_ok());
            }
        }

        /// The next change of the key, or of the setting, would leave it
        /// tied to what is no longer there.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn no_value_is_tied_to_what_the_key_changes(pool: PgPool) {
            const MARK: Mark = Mark {
                column: "form",
                readable: "readable",
                encrypted: "encrypted",
            };
            const MARKED: EncryptedColumn = NOTE.marked(&MARK);
            const FOUND: EncryptedColumn =
                NOTE.found_by("note_fingerprint", crate::crypto::Same::Exact);
            const LISTS: [(&[EncryptedColumn], &str); 8] = [
                (&[NICK, NAME.tied_to(&["encrypted_nick"])], "encrypted_nick"),
                (
                    &[FOUND, NAME.tied_to(&["note_fingerprint"])],
                    "note_fingerprint",
                ),
                (&[NAME.tied_to(&["name"])], "name"),
                (&[NAME.tied_to(&["owner_id", "key_version"])], "key_version"),
                (&[NAME.tied_to(&["form"]), MARKED], "form"),
                // What it says is what counts, but not beside its own ties.
                (
                    &[NICK.tied_to(&["address"]), NAME.tied_to(&["nick"])],
                    "nick",
                ),
                (&[NOTE.tied_to(&["note"])], "note"),
                // What finds a row by a fingerprint opens no other value.
                (&[NICK, FOUND.tied_to(&["address", "nick"])], "nick"),
            ];
            const SAID_BY_ANOTHER: &[EncryptedColumn] = &[
                NOTE.tied_to(&["nick"]),
                NICK,
                NAME.tied_to(&["address", "nick"]),
            ];
            const ELSEWHERE: &[EncryptedColumn] = &[
                NAME.tied_to(&["address", "owner_id"]),
                EncryptedColumn::new("things.others", "sealed").in_place_of("address"),
            ];
            migrate(&pool).await;
            for (list, tie) in LISTS {
                let tied = list.iter().rfind(|column| column.ties.contains(&tie));
                let name = tied.expect("one of them").name;
                for mode in MODES {
                    let encryption = Encryption::for_tests().with_mode(mode);
                    let started =
                        ModuleKeys::start("things", pool.clone().into(), list, &encryption).await;
                    let error = started.expect_err(tie);
                    assert!(
                        matches!(&error, KeysError::WronglyTied { column, tie: found }
                            if column.name == name && *found == tie),
                        "{error}"
                    );
                }
            }
            assert!(versions(&pool).await.is_empty(), "and has made no key");
            for fine in [LISTED, SAID_BY_ANOTHER, ELSEWHERE] {
                let mistake = Protected::from(fine).mistake();
                assert!(mistake.is_none(), "{mistake:?}");
            }
        }

        /// So that no code writes one of two columns, or forgets a tie, and
        /// finds out when the value is read.
        #[sqlx::test]
        #[ignore = "needs DATABASE_URL; run with --include-ignored"]
        async fn writes_a_value_only_as_its_column_says(pool: PgPool) {
            migrate(&pool).await;

            for mode in MODES {
                let encryption = Encryption::for_tests().with_mode(mode);
                let keys = start(&pool, &encryption).await.expect("start");
                let key = keys.to_write().await.expect("a key");
                let row = key.row(Uuid::now_v7());
                let refused = |column: &EncryptedColumn, why: &str| {
                    let error = row.seal(column, b"value").expect_err(why);
                    let source = std::error::Error::source(&error).expect("its reason");
                    assert!(source.to_string().contains(why), "{source}");
                };

                refused(&NOTE, "write both, with `seal_in_place`");
                refused(&LINK, "is tied to address");
                assert!(row.seal_in_place(&NAME, "value").is_err());
                let nul = row.seal_in_place(&NOTE, "a\0b").expect_err("a NUL");
                let nul = std::error::Error::source(&nul).expect("its reason");
                assert!(nul.to_string().contains("holds a NUL"), "{nul}");
                let ties = [("address", None), ("owner_id", None)];
                let sealed = row.tied_to(&ties).seal(&LINK, b"value").expect("sealed");
                let opener = keys.to_read([row.version()]).await.expect("the key");
                let opened = opener.row(row.id, row.version()).tied_to(&ties);
                assert_eq!(opened.open(&LINK, &sealed), Ok(b"value".to_vec()));
            }
        }
    }
}
